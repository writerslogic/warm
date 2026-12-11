// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

import CryptoKit
import Darwin
import Foundation
import LocalAuthentication
import Security

struct Rejected: Error {
    let message: String
}

final class AuthorizationResult: @unchecked Sendable {
    private let lock = NSLock()
    private var approved = false

    func set(_ value: Bool) {
        lock.lock()
        approved = value
        lock.unlock()
    }

    func get() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return approved
    }
}

func authorize(_ context: LAContext) throws {
    let completed = DispatchSemaphore(value: 0)
    let result = AuthorizationResult()
    context.evaluatePolicy(.deviceOwnerAuthentication,
                           localizedReason: "Authorize this WARM asset signature") { approved, _ in
        result.set(approved)
        completed.signal()
    }
    try require(completed.wait(timeout: .now() + 45) == .success && result.get(),
                "Operator authorization was denied or timed out")
}

func require(_ condition: Bool, _ message: String) throws {
    if !condition { throw Rejected(message: message) }
}

func readRegular(_ path: String, maximum: Int) throws -> Data {
    let descriptor = open(path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK)
    try require(descriptor >= 0, "Cannot open the configured public file")
    defer { close(descriptor) }
    var before = stat()
    try require(fstat(descriptor, &before) == 0 && before.st_mode & S_IFMT == S_IFREG,
                "Configured input must be a regular non-symlink file")
    try require(before.st_uid == getuid() || before.st_uid == 0, "Configured input has an unexpected owner")
    try require(before.st_mode & 0o022 == 0, "Configured input is writable by another account")
    try require(before.st_size >= 0 && before.st_size <= maximum, "Configured input exceeds its limit")
    let handle = FileHandle(fileDescriptor: descriptor, closeOnDealloc: false)
    let bytes = try handle.read(upToCount: maximum + 1) ?? Data()
    var after = stat()
    try require(fstat(descriptor, &after) == 0 && before.st_size == after.st_size
                && before.st_mtimespec.tv_sec == after.st_mtimespec.tv_sec
                && before.st_mtimespec.tv_nsec == after.st_mtimespec.tv_nsec
                && before.st_ctimespec.tv_sec == after.st_ctimespec.tv_sec
                && before.st_ctimespec.tv_nsec == after.st_ctimespec.tv_nsec
                && bytes.count == after.st_size && bytes.count <= maximum,
                "Configured input changed while being read")
    return bytes
}

func hexadecimal(_ data: Data) -> String {
    SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
}

func containsValue(_ value: Any, matching predicate: (String) -> Bool) -> Bool {
    if let text = value as? String { return predicate(text) }
    if let data = value as? Data { return predicate(data.map { String(format: "%02x", $0) }.joined()) }
    if let values = value as? [Any] { return values.contains { containsValue($0, matching: predicate) } }
    if let values = value as? [String: Any] { return values.values.contains { containsValue($0, matching: predicate) } }
    return false
}

func property(_ value: Any, label: String) -> String? {
    if let dictionary = value as? [String: Any] {
        if dictionary[kSecPropertyKeyLabel as String] as? String == label {
            return dictionary[kSecPropertyKeyValue as String] as? String
        }
        for nested in dictionary.values {
            if let match = property(nested, label: label) { return match }
        }
    }
    if let array = value as? [Any] {
        for nested in array {
            if let match = property(nested, label: label) { return match }
        }
    }
    return nil
}

func certificates(_ pem: String) throws -> [SecCertificate] {
    let expression = try NSRegularExpression(pattern: "-----BEGIN CERTIFICATE-----([A-Za-z0-9+/=\\r\\n]+)-----END CERTIFICATE-----")
    let range = NSRange(pem.startIndex..<pem.endIndex, in: pem)
    let matches = expression.matches(in: pem, range: range)
    try require(!matches.isEmpty && matches.count <= 8, "Certificate chain length is invalid")
    let remainder = expression.stringByReplacingMatches(in: pem, range: range, withTemplate: "")
    try require(remainder.allSatisfy { $0.isWhitespace }, "Chain file must contain only public certificates")
    return try matches.map { match in
        guard let span = Range(match.range(at: 1), in: pem),
              let der = Data(base64Encoded: String(pem[span]).filter { !$0.isWhitespace }),
              let certificate = SecCertificateCreateWithData(nil, der as CFData) else {
            throw Rejected(message: "Certificate chain is invalid")
        }
        return certificate
    }
}

func main() throws {
    let arguments = Array(CommandLine.arguments.dropFirst())
    try require(arguments.count == 2 || arguments.count == 3, "Use --config FILE [--signer-info]")
    try require(arguments[0] == "--config" && (arguments.count == 2 || arguments[2] == "--signer-info"),
                "Unsupported signer arguments")
    let raw = try readRegular(arguments[1], maximum: 16 * 1024)
    guard let config = try JSONSerialization.jsonObject(with: raw) as? [String: Any] else {
        throw Rejected(message: "Signer configuration must be an object")
    }
    try require(Set(config.keys) == Set(["certificate_sha256", "chain_path", "keychain_scope", "key_label", "tsa_url"]),
                "Unexpected signer configuration fields")
    guard let fingerprint = config["certificate_sha256"] as? String,
          let chainPath = config["chain_path"] as? String,
          let keychainScope = config["keychain_scope"] as? String,
          let label = config["key_label"] as? String else {
        throw Rejected(message: "Signer configuration is incomplete")
    }
    try require(fingerprint.count == 64 && fingerprint.allSatisfy { "0123456789abcdef".contains($0) },
                "Invalid certificate SHA-256")
    try require(label.hasPrefix("HMS C2PA ") && label.utf8.count <= 128, "A dedicated HMS C2PA key label is required")
    try require(keychainScope == "user-search-list", "Unsupported keychain scope")
    let chainData = try readRegular(chainPath, maximum: 64 * 1024)
    guard let chain = String(data: chainData, encoding: .ascii) else {
        throw Rejected(message: "Certificate chain must be ASCII PEM")
    }
    let chainCertificates = try certificates(chain)
    let leaf = chainCertificates[0]
    try require(hexadecimal(SecCertificateCopyData(leaf) as Data) == fingerprint, "Leaf certificate differs from configured identity")
    var certificateError: Unmanaged<CFError>?
    guard let values = SecCertificateCopyValues(leaf, [kSecOIDExtendedKeyUsage, kSecOIDBasicConstraints, kSecOIDX509V1SubjectName] as CFArray, &certificateError) as? [String: Any],
          let eku = values[kSecOIDExtendedKeyUsage as String] else {
        throw Rejected(message: "Leaf certificate has no extended key usage")
    }
    guard let subject = values[kSecOIDX509V1SubjectName as String],
          let name = property(subject, label: "2.5.4.10"), !name.isEmpty else {
        throw Rejected(message: "Claim certificate must identify its organization")
    }
#if HMS_C2PA_TEST_ONLY
    try require(name == "HMS ephemeral test organization" && label.hasPrefix("HMS C2PA ephemeral "),
                "Test-only signer is restricted to ephemeral test identities")
#endif
    try require(containsValue(eku) {
        ["1.3.6.1.5.5.7.3.36", "1.3.6.1.4.1.62558.2.1", "2b06010505070324", "2b0601040183e85e0201"].contains($0)
    },
                "Certificate is not for document/claim signing")
    if let constraints = values[kSecOIDBasicConstraints as String] {
        try require(property(constraints, label: "Certificate Authority") == "No", "A CA certificate cannot be a claim signer")
    }
    guard let publicKey = SecCertificateCopyKey(leaf),
          let attributes = SecKeyCopyAttributes(publicKey) as? [String: Any] else {
        throw Rejected(message: "Certificate public key is unavailable")
    }
    try require(attributes[kSecAttrKeyType as String] as? String == kSecAttrKeyTypeECSECPrimeRandom as String
                && (attributes[kSecAttrKeySizeInBits as String] as? NSNumber)?.intValue == 256,
                "The local signer requires an ES256/P-256 identity")
    guard let publicKeyHash = attributes[kSecAttrApplicationLabel as String] as? Data else {
        throw Rejected(message: "Certificate public-key identifier is unavailable")
    }
    let authentication = LAContext()
    authentication.interactionNotAllowed = true
    authentication.touchIDAuthenticationAllowableReuseDuration = 0
    defer { authentication.invalidate() }
    let query: [String: Any] = [kSecClass as String: kSecClassIdentity,
                              kSecAttrPublicKeyHash as String: publicKeyHash,
                              kSecReturnRef as String: true,
                              kSecMatchLimit as String: kSecMatchLimitAll,
                              kSecUseAuthenticationContext as String: authentication]
    var result: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &result)
    try require(status == errSecSuccess, "Configured keychain identity is unavailable or locked")
    guard let identities = result as? [SecIdentity] else {
        throw Rejected(message: "Identity lookup returned an invalid result")
    }
    var selected: SecIdentity?
    for identity in identities {
        var certificate: SecCertificate?
        try require(SecIdentityCopyCertificate(identity, &certificate) == errSecSuccess && certificate != nil,
                    "Cannot inspect keychain identity")
        if hexadecimal(SecCertificateCopyData(certificate!) as Data) == fingerprint {
            try require(selected == nil, "Configured certificate matches multiple identities")
            selected = identity
        }
    }
    guard let identity = selected else { throw Rejected(message: "Configured leaf has no matching keychain identity") }
    if arguments.count == 3 {
        var info: [String: Any] = ["alg": "es256", "sign_cert": chain, "reserve_size": 10000 + chainData.count]
        info["hms_c2pa_claim_signing_eku"] = containsValue(eku) {
            ["1.3.6.1.4.1.62558.2.1", "2b0601040183e85e0201"].contains($0)
        }
#if HMS_C2PA_TEST_ONLY
        info["hms_test_only"] = true
        info["hms_user_presence_required"] = false
#else
        info["hms_test_only"] = false
        info["hms_user_presence_required"] = true
#endif
        if let tsa = config["tsa_url"] as? String {
            guard let url = URL(string: tsa), url.scheme == "https", url.user == nil, url.password == nil else {
                throw Rejected(message: "Timestamp service must be an HTTPS URL without credentials")
            }
            info["tsa_url"] = tsa
        } else {
            try require(config["tsa_url"] is NSNull, "Timestamp service must be a URL or null")
        }
        try FileHandle.standardOutput.write(contentsOf: JSONSerialization.data(withJSONObject: info, options: [.sortedKeys]))
        return
    }
    var message = Data()
    while message.count <= 1024 * 1024 {
        let chunk = try FileHandle.standardInput.read(upToCount: min(64 * 1024, 1024 * 1024 + 1 - message.count)) ?? Data()
        if chunk.isEmpty { break }
        message.append(chunk)
    }
    try require(!message.isEmpty && message.count <= 1024 * 1024, "Signing input is empty or exceeds its limit")
#if !HMS_C2PA_TEST_ONLY
    authentication.interactionNotAllowed = false
    try authorize(authentication)
#endif
    var privateKey: SecKey?
    try require(SecIdentityCopyPrivateKey(identity, &privateKey) == errSecSuccess && privateKey != nil,
                "Private-key access was denied")
    guard let keyAttributes = SecKeyCopyAttributes(privateKey!) as? [String: Any] else {
        throw Rejected(message: "Private-key attributes are unavailable")
    }
    try require(keyAttributes[kSecAttrKeyClass as String] as? String == kSecAttrKeyClassPrivate as String,
                "Configured identity did not yield a private key")
    guard let derivedPublicKey = SecKeyCopyPublicKey(privateKey!),
          let derived = SecKeyCopyExternalRepresentation(derivedPublicKey, nil) as Data?,
          let certified = SecKeyCopyExternalRepresentation(publicKey, nil) as Data?,
          derived == certified else {
        throw Rejected(message: "Keychain private key does not match the configured certificate")
    }
    // kSecValueRef reads this item's own record; kSecMatchItemList would search every keychain in the
    // user search list and make securityd prompt to unlock any unrelated locked keychain.
    let attributesQuery: [String: Any] = [kSecClass as String: kSecClassKey,
                                        kSecValueRef as String: privateKey!,
                                        kSecUseAuthenticationContext as String: authentication,
                                        kSecReturnAttributes as String: true]
    var itemAttributes: CFTypeRef?
    try require(SecItemCopyMatching(attributesQuery as CFDictionary, &itemAttributes) == errSecSuccess,
                "Keychain key metadata is unavailable")
    guard let storedAttributes = itemAttributes as? [String: Any] else {
        throw Rejected(message: "Keychain key metadata is invalid")
    }
    try require(storedAttributes[kSecAttrLabel as String] as? String == label, "Keychain key does not have the dedicated configured label")
    try require((keyAttributes[kSecAttrIsExtractable as String] as? NSNumber)?.boolValue == false,
                "Keychain signing requires a non-extractable private key")
    try require(SecKeyIsAlgorithmSupported(privateKey!, .sign, .ecdsaSignatureMessageX962SHA256), "Key does not support ES256")
    var signingError: Unmanaged<CFError>?
    guard let signature = SecKeyCreateSignature(privateKey!, .ecdsaSignatureMessageX962SHA256, message as CFData, &signingError) else {
        throw Rejected(message: "Keychain signing failed or authorization was denied")
    }
    let normalized = try P256.Signing.ECDSASignature(derRepresentation: signature as Data).rawRepresentation
    try FileHandle.standardOutput.write(contentsOf: normalized)
}

do {
    try main()
} catch {
    let message = (error as? Rejected)?.message ?? "Signer operation failed"
    FileHandle.standardError.write(Data(("HMS Keychain signer: " + message + "\n").utf8))
    exit(1)
}
