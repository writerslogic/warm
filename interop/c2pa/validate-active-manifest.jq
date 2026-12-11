def assertion_uri($active; $label):
  "self#jumbf=/c2pa/" + $active + "/c2pa.assertions/" + $label;
def references($uri; $active; $label):
  $uri == ("self#jumbf=c2pa.assertions/" + $label)
  or $uri == assertion_uri($active; $label);
def authenticated($results; $active; $label):
  any($results.success[]?;
    .code == "assertion.hashedURI.match" and .url == assertion_uri($active; $label));

.active_manifest as $active
| (.manifests[$active] // {}) as $manifest
| ($manifest.claim // {}) as $claim
| ($claim.claim_generator_info // {}) as $generator
| ($manifest.assertion_store // {} | to_entries) as $assertions
| .validation_results.activeManifest as $results
| ($assertions | map(select(.value.relationship? == "parentOf"))) as $parents
| ($assertions | map(select(.key == "c2pa.actions.v2"))) as $actions
| ($assertions | map(select(.key == $provenance_label))) as $hms
| (($claim.created_assertions // []) + ($claim.gathered_assertions // [])) as $refs
| ($refs | map(select(references(.url; $active; $parents[0].key)))) as $parent_refs
| $actions[0].value.actions[0] as $opened
| $opened.parameters.ingredients as $opened_refs
| ($active | type == "string" and length > 0)
  and ($claim.claim_version == 2)
  and ($generator.name == $product)
  and ($generator.version == $version)
  and ($generator.specVersion == $spec)
  and any($results.success[]?;
    .code == "claimSignature.validated" and .url == ("self#jumbf=/c2pa/" + $active + "/c2pa.signature"))
  and any($results.success[]?;
    .code == "assertion.dataHash.match" and .url == assertion_uri($active; "c2pa.hash.data"))
  and ([.validation_results | .. | objects | .failure? // empty | .[].code]
    | all($allow_untrusted and . == "signingCredential.untrusted"))
  and (($parents | length) == 1)
  and ($parents[0].key | test("^c2pa\\.ingredient(\\.v[0-9]+)?(__[0-9]+)?$"))
  and (($actions | length) == 1)
  and ($actions[0].value.allActionsIncluded == true)
  and (($actions[0].value.actions | length) == 1)
  and ($opened.action == "c2pa.opened")
  and ($opened | has("digitalSourceType") | not)
  and (($opened_refs | length) == 1)
  and references($opened_refs[0].url; $active; $parents[0].key)
  and (($parent_refs | length) == 1)
  and ($opened_refs[0].hash | type == "string" and length > 0)
  and ($opened_refs[0].hash == $parent_refs[0].hash)
  and (($opened_refs[0].alg // $claim.alg) == "sha256")
  and (($opened_refs[0].alg // $claim.alg) == ($parent_refs[0].alg // $claim.alg))
  and authenticated($results; $active; $parents[0].key)
  and authenticated($results; $active; $actions[0].key)
  and (($hms | length) == 1)
  and ($hms[0].value.memoryDigest == $digest)
  and ($hms[0].value.memoryDigestAlg == "sha256")
  and ($hms[0].value.profile == $provenance_profile)
  and authenticated($results; $active; $hms[0].key)
