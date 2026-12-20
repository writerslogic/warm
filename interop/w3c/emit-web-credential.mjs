// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFile} from 'node:fs/promises';
import {DataIntegrityProof} from '@digitalbazaar/data-integrity';
import {createSignCryptosuite, createVerifyCryptosuite} from '@digitalbazaar/eddsa-jcs-2022-cryptosuite';
import * as Ed25519Multikey from '@digitalbazaar/ed25519-multikey';
import * as vc from '@digitalbazaar/vc';
import jsigs from 'jsonld-signatures';

const issuer = 'did:web:issuer.example';
const id = `${issuer}#fact-signing`;
const key = await Ed25519Multikey.generate({id, controller: issuer});
const publicKey = await key.export({publicKey: true});
const document = {
  '@context': ['https://www.w3.org/ns/did/v1', 'https://w3id.org/security/multikey/v1'],
  id: issuer,
  verificationMethod: [{id, type: 'Multikey', controller: issuer, publicKeyMultibase: publicKey.publicKeyMultibase}],
  assertionMethod: [id]
};
const warmContextUrl = 'https://docs.holographic-memory.com/ns/hms/v1.jsonld';
const warmContext = JSON.parse(await readFile(new URL('../../docs/reference/fixtures/warm-v1-context.jsonld', import.meta.url), 'utf8'));
const documentLoader = async url => {
  if(url === issuer) {
    return {documentUrl: url, document};
  }
  if(url === id) {
    return {documentUrl: url, document: {'@context': document['@context'], ...document.verificationMethod[0]}};
  }
  if(url === warmContextUrl) {
    return {documentUrl: url, document: warmContext};
  }
  return vc.defaultDocumentLoader(url);
};

const content = 'A fact signed by an independent issuer.';
const source = 'https://issuer.example/facts/interop';
const credential = await jsigs.sign({
  '@context': ['https://www.w3.org/ns/credentials/v2', warmContextUrl],
  id: 'urn:example:fact-credential',
  type: ['VerifiableCredential', 'HMSFactCredential'],
  issuer,
  validFrom: '2025-05-15T00:00:00Z',
  credentialSubject: {
    id: 'urn:hms:fact:interop',
    contentHash: createHash('sha256').update(content).digest('hex'),
    sourceUri: source,
    encodingMethod: 'holographic-reduced-representation',
    dimensions: 64
  }
}, {
  suite: new DataIntegrityProof({signer: key.signer(), cryptosuite: createSignCryptosuite()}),
  purpose: new jsigs.purposes.AssertionProofPurpose(),
  documentLoader
});
const result = await jsigs.verify(credential, {
  suite: new DataIntegrityProof({cryptosuite: createVerifyCryptosuite()}),
  purpose: new jsigs.purposes.AssertionProofPurpose(),
  documentLoader
});
assert.equal(result.verified, true, result.error?.message);
process.stdout.write(`${JSON.stringify({document, credential, content, source}, null, 2)}\n`);
