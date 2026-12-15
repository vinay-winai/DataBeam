"""Verify actual Android sender recovery from an unavailable public relay."""
import base64, hashlib, json, os, subprocess, time, uuid
import xml.etree.ElementTree as ET
from xml.sax.saxutils import escape
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / 'android/.tools/smoke'
WORK.mkdir(exist_ok=True)
ADB = 'X:/asproj/platform-tools/adb.exe'
APP = os.environ.get('DATABEAM_TEST_PACKAGE', 'com.vinaywinai.databeam')
RUNNER = APP + '.test/com.vinaywinai.databeam.SmokeInstrumentation'
CROC = str(ROOT / 'target/croc-bundle/x86_64-pc-windows-msvc/croc.exe')


def adb(*args, data=None, check=True):
    return subprocess.run([ADB, *args], input=data, capture_output=True, check=check, timeout=30)


TEST_RELAYS = [
    '1.getcroc.com:9099',
    '1.getcroc.com:9009',
    '2.getcroc.com:9009',
    '3.getcroc.com:9009',
    '4.getcroc.com:9009',
]


def sha256_mod(code: str, mod: int) -> int:
    acc = 0
    for b in hashlib.sha256(code.encode('utf-8')).digest():
        acc = (acc * 256 + b) % mod
    return acc


raw_relays = adb('exec-out', 'run-as', APP, 'cat', 'shared_prefs/croc-relays.xml', check=False)
had_relays = raw_relays.returncode == 0 and raw_relays.stdout.lstrip().startswith(b'<?xml')
if had_relays:
    ET.fromstring(raw_relays.stdout)

manifest_json = json.dumps({
    'version': 1,
    'revision': 99999,
    'relays': TEST_RELAYS,
    'compat_pool_sizes': [len(TEST_RELAYS)],
    'esm_relays': ['129.225.84.238:9009'],
})
test_prefs_xml = (
    "<?xml version='1.0' encoding='utf-8' standalone='yes' ?>\n"
    "<map>\n"
    f"    <long name=\"checked_at_wall_ms\" value=\"{int(time.time() * 1000)}\" />\n"
    f"    <string name=\"manifest\">{escape(manifest_json)}</string>\n"
    "</map>\n"
).encode('utf-8')

code = next('recovery-' + str(i) for i in range(1000) if sha256_mod('recovery-' + str(i), len(TEST_RELAYS)) == 0)
cfg = dict(id='recovery-' + uuid.uuid4().hex[:8], action='send', mode='Croc', code=code, fixture=True)
args = [ADB, 'shell', 'am', 'instrument', '-w', '-e', 'config', base64.b64encode(json.dumps(cfg).encode()).decode(), RUNNER]
lines = []
phone = None
try:
    adb('shell', 'am', 'force-stop', APP, check=False)
    adb('shell', 'run-as', APP, 'mkdir', '-p', 'shared_prefs')
    adb('shell', 'run-as', APP, 'tee', 'shared_prefs/croc-relays.xml', data=test_prefs_xml)
    phone = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    replacement = None
    for line in phone.stdout:
        lines.append(line)
        print(line.rstrip(), flush=True)
        if 'replacement_code=' in line:
            replacement = line.split('replacement_code=', 1)[1].strip()
            break
    if not replacement:
        raise RuntimeError('No replacement code generated')
    idx = sha256_mod(replacement, len(TEST_RELAYS))
    assert replacement != code and idx != 0
    relay = TEST_RELAYS[idx]
    dest = WORK / cfg['id']
    dest.mkdir()
    result = subprocess.run([CROC, '--yes', '--ignore-stdin', '--relay', relay, '--out', str(dest)], env=dict(os.environ, CROC_SECRET=replacement), capture_output=True, text=True, timeout=75)
    (WORK / (cfg['id'] + '-desktop.log')).write_text(result.stdout + result.stderr, encoding='utf-8')
    assert result.returncode == 0, result.stdout + result.stderr
    target = next(dest.rglob('smoke-fixture.bin'))
    expected = hashlib.sha256(bytes(i % 251 for i in range(32768)) * 32).hexdigest()
    assert hashlib.sha256(target.read_bytes()).hexdigest() == expected
    print('PASS actual sender relay recovery and file hash', flush=True)
finally:
    adb('shell', 'am', 'force-stop', APP, check=False)
    if phone is not None and phone.poll() is None:
        phone.terminate()
    if had_relays:
        adb('shell', 'run-as', APP, 'tee', 'shared_prefs/croc-relays.xml', data=raw_relays.stdout, check=False)
    else:
        adb('shell', 'run-as', APP, 'rm', '-f', 'shared_prefs/croc-relays.xml', check=False)
    (WORK / (cfg['id'] + '-android.log')).write_text(''.join(lines), encoding='utf-8')
