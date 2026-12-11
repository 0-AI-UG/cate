#!/usr/bin/env python3
"""Replay the exact approved Cargo graph and record all four policy checks."""
from hashlib import file_digest, sha256
import json
from pathlib import Path
import subprocess
import sys
import tomllib

mode = sys.argv[4:]
# rebuild-host.py repins crates that crates.io yanked after the v4 audit.
repinned_yanked = mode[1:] == ['--repinned-yanked']
if repinned_yanked:
    mode = mode[:1]
main_resource_outcome = mode == ["--main-resource-outcome"]
routed_surface = mode == ["--routed-surface"] or main_resource_outcome
native_surface = mode == ["--native-surface"] or routed_surface
if sys.flags.optimize or len(sys.argv) < 4 or (mode and not native_surface):
    raise SystemExit("usage: python3 -B audit-approved-candidate.py <repo> <workspace> <evidence> [--native-surface | --routed-surface | --main-resource-outcome [--repinned-yanked]]")
if repinned_yanked and not main_resource_outcome:
    raise SystemExit("--repinned-yanked applies to --main-resource-outcome")

repo, workspace, evidence = (Path(item).resolve() for item in sys.argv[1:4])
tools = json.loads((repo / 'config/tools.json').read_text())
release = json.loads((repo / 'config/release.json').read_text())
checks = ('advisories', 'bans', 'licenses', 'sources')
triples = sorted(set(sum((release[key] for key in ('desktop_targets', 'engine_targets', 'mobile_targets')), [])))
evidence.mkdir(exist_ok=True)
def output(*args):
    return subprocess.check_output(args, cwd=workspace, text=True).strip()

def digest(file):
    with file.open('rb') as stream:
        return file_digest(stream, 'sha256').hexdigest()

archives = list((workspace / 'target/advisory-db').glob('*/.git'))
assert len(archives) == 1
advisory = archives[0].parent
assert output('git', '-C', str(advisory), 'status', '--porcelain') == ''
assert output('git', '-C', str(advisory), 'rev-parse', 'HEAD') == tools['advisory_db']['revision']
assert output('cargo', 'deny', '--version') == f'cargo-deny {tools["cargo_deny"]}'
assert output('rustc', '--version').split()[1] == tools['rust']
policy = workspace / 'deny.toml'
lock = workspace / 'Cargo.lock'
policy_digest, lock_digest = digest(policy), digest(lock)
assert policy_digest == digest(repo / 'deny.toml')
prior = repo / 'reports/servo-embedding-probe/compatibility-syn-final-candidate.Cargo.lock'
assert digest(prior) == '086e66ddf7d430e869fa26b612f0880890ca84bc4b5dc36bbd14d35cfde9924d'
before = tomllib.loads(prior.read_text())
candidate = tomllib.loads(lock.read_text())
owner, = [package for package in candidate['package'] if package['name'] == 'cate-browser']
for dependency in ('dpi', 'rustls'):
    owner['dependencies'].remove(dependency)
manifest = (workspace / 'Cargo.toml').read_bytes()
feature = 'cate-browser/servo-frame-probe'
if native_surface:
    paint, = (package for package in candidate['package'] if package['name'] == 'servo-paint-api')
    original, = (package for package in before['package'] if package['name'] == 'servo-paint-api')
    assert paint['version'] == original['version'] and 'source' not in paint and 'checksum' not in paint
    paint['source'], paint['checksum'] = original['source'], original['checksum']
    paint['dependencies'].remove('mach2')
    patch_line = b'servo-paint-api = { path = "../servo-src/servo-paint-api-0.8.0" }\n'
    assert manifest.count(patch_line) == 1
    manifest = manifest.replace(patch_line, b'', 1)
    feature = 'cate-browser/servo-native-surface'
else:
    assert lock_digest == '620d562a3ee6ce3f3cc87e88cacfde1dc5c0457ab9950366742be48f62c40db4'
if routed_surface:
    if not main_resource_outcome:
        assert lock_digest == 'db204e823997761655d0257a62990405a19d4db0fdbedbfc9a91d3dcef6aa22e'
    servo, = (package for package in candidate['package'] if package['name'] == 'servo')
    original, = (package for package in before['package'] if package['name'] == 'servo')
    assert servo['version'] == original['version'] and 'source' not in servo and 'checksum' not in servo
    servo['source'], servo['checksum'] = original['source'], original['checksum']
    patch_line = b'servo = { path = "../servo-src/servo-0.8.0" }\n'
    assert manifest.count(patch_line) == 1
    manifest = manifest.replace(patch_line, b'', 1)
    feature = 'cate-browser/servo-page-routing'
if main_resource_outcome:
    assert lock_digest == ('de3caddaf7709bc6cae1d11d465155eb562d68ae8c3974511c092c4783d937a8' if repinned_yanked
                           else '75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202')
    if repinned_yanked:
        package, = (item for item in candidate['package'] if item['name'] == 'pin-project-lite')
        original, = (item for item in before['package'] if item['name'] == 'pin-project-lite')
        assert (package['version'], package['checksum']) == (
            '0.2.19', 'f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe')
        assert original['version'] == '0.2.17'
        package['version'], package['checksum'] = original['version'], original['checksum']
        old_pin = b'version = "=1.0.229"'
        new_pin = b'version = "=1.0.230"'
        assert manifest.count(new_pin) == 1 and old_pin not in manifest
        manifest = manifest.replace(new_pin, old_pin)
        for name in ('serde', 'serde_core', 'serde_derive'):
            updated, = (item for item in candidate['package'] if item['name'] == name)
            original, = (item for item in before['package'] if item['name'] == name)
            assert (updated['version'], original['version']) == ('1.0.230', '1.0.229')
            updated['version'], updated['checksum'] = original['version'], original['checksum']
    for name in ('servo-constellation', 'servo-constellation-traits'):
        package, = (item for item in candidate['package'] if item['name'] == name)
        original, = (item for item in before['package'] if item['name'] == name)
        assert package['version'] == original['version'] == '0.8.0'
        assert 'source' not in package and 'checksum' not in package
        package['source'], package['checksum'] = original['source'], original['checksum']
        patch_line = f'{name} = {{ path = "../servo-src/{name}-0.8.0" }}\n'.encode()
        assert manifest.count(patch_line) == 1
        manifest = manifest.replace(patch_line, b'', 1)
    browser = tomllib.loads((workspace / 'crates/cate-browser/Cargo.toml').read_text())
    assert browser['features']['servo-main-resource-outcome'] == ['servo-page-routing']
    feature = 'cate-browser/servo-main-resource-outcome'
assert candidate == before, 'unexpected lock drift outside the declared candidate changes'
assert sha256(manifest).hexdigest() == '4eecdf586bb98acc0db521a2296f9088210b4d93e7190b1550a8c9cd164c8d63'
command = ['cargo', 'deny', '--frozen', '--exclude-dev', '--features',
           f'cate-desktop/native-ui,{feature}', '--format', 'json']
result = {}
for target in triples:
    path = evidence / f'{target}.jsonl'
    with path.open('w') as raw:
        code = subprocess.run(command + ['--target', target, 'check', '--show-stats', *checks],
                              cwd=workspace, stdout=raw, stderr=subprocess.STDOUT).returncode
    print(f'{target} {code}', flush=True)
    if code != 0:
        continue
    reports = [json.loads(line) for line in path.read_text().splitlines() if line.startswith('{')]
    stats, = [row['fields'] for row in reports if row.get('type') == 'summary']
    result[target] = {check: stats[check]['errors'] for check in checks}
assert digest(policy) == policy_digest and digest(lock) == lock_digest
assert len(result) == len(triples) and all(row == dict.fromkeys(checks, 0) for row in result.values())
receipt = {'schema': 1, 'candidateLockSha256': lock_digest, 'policySha256': policy_digest,
           'cargoDenyVersion': tools['cargo_deny'], 'rustVersion': tools['rust'],
           'advisoryRevision': tools['advisory_db']['revision'], 'targets': result}
(evidence / 'audit.json').write_text(json.dumps(receipt, indent=2, sort_keys=True) + '\n')
