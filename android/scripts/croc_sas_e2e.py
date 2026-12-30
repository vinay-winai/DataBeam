"""Live PC <-> Android 2FA (SAS) E2E suite: confirm/reject, History resume, auto-verify, reprompt, and token clearing."""
from pathlib import Path
import base64
import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time
import uuid
import xml.etree.ElementTree as ET

from _e2e_state import (
    approve_pc_sas_matching_phone,
    assert_idle,
    parse_croc_sas_resume_token,
    read_state,
    stream_state,
)

sys.stdout.reconfigure(encoding='utf-8')

ROOT = Path(__file__).resolve().parents[2]
ADB = os.environ.get('ADB','X:/asproj/platform-tools/adb.exe')
APP = os.environ.get('DATABEAM_TEST_PACKAGE', 'com.vinaywinai.databeam')
RUNNER = f'{APP}.test/com.vinaywinai.databeam.SmokeInstrumentation'
CROC = ROOT / 'target/croc-bundle/x86_64-pc-windows-msvc/croc.exe'


def main():
    work = ROOT / 'android/.tools/smoke/croc-sas-e2e' / str(uuid.uuid4())
    work.mkdir(parents=True)
    print('Artifacts:', work, flush=True)

    def adb(*params, data=None, check=True, timeout=30):
        p = subprocess.run([ADB, *map(str, params)], input=data, capture_output=True, timeout=timeout)
        if check and p.returncode:
            raise RuntimeError((p.stdout + p.stderr).decode(errors='replace'))
        return p.stdout

    assert_idle(ADB, RUNNER, app_id=APP)

    snapshots = {}
    for name in ('settings.xml', 'transfer.xml', 'permissions.xml', 'troubleshoot-news.xml'):
        read = subprocess.run([ADB, 'exec-out', 'run-as', APP, 'cat', 'shared_prefs/' + name], capture_output=True, timeout=25)
        if read.returncode or not read.stdout.lstrip().startswith(b'<?xml'):
            err = (read.stdout + read.stderr).decode(errors='replace')
            if 'No such file or directory' not in err:
                raise RuntimeError(err)
            snapshots[name] = None
        else:
            ET.fromstring(read.stdout)
            snapshots[name] = read.stdout

    procs, handles, ports, sessions, states = [], [], [], [], []
    passed = False
    relay_ports = (39669, 39670)
    relay = f'127.0.0.1:{relay_ports[0]}'

    def spawn(cmd, label, env=None, stdin=None):
        out = (work / (label + '.log')).open('wb')
        handles.append(out)
        p = subprocess.Popen(
            list(map(str, cmd)),
            stdin=stdin,
            stdout=out,
            stderr=subprocess.STDOUT,
            env=env,
            creationflags=0x08000000 if os.name == 'nt' else 0,
        )
        procs.append(p)
        return p

    def stop(p):
        if p.poll() is None:
            p.terminate()
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait(timeout=5)

    def run_config(cfg, label):
        encoded = base64.b64encode(json.dumps(cfg).encode()).decode()
        return spawn([ADB, 'shell', 'am', 'instrument', '-w', '-e', 'config', encoded, RUNNER], label)

    def run_sas_history(cfg, label):
        encoded = base64.b64encode(json.dumps(cfg).encode()).decode()
        return spawn([ADB, 'shell', 'am', 'instrument', '-w', '-e', 'croc_sas_e2e', encoded, RUNNER], label)

    def croc_env(code, resume_token=None):
        env = dict(
            os.environ,
            CROC_SECRET=code,
            DATABEAM_CROC_SAS_GATE='1',
            DATABEAM_CROC_PROGRESS='1',
            DATABEAM_CROC_FILE_DIGEST='1',
            CROC_NO_UPDATE_CHECK='1',
        )
        if resume_token:
            env['DATABEAM_CROC_SAS_RESUME_TOKEN'] = resume_token
        else:
            env.pop('DATABEAM_CROC_SAS_RESUME_TOKEN', None)
        return env

    def sha256_file(path: Path) -> str:
        h = hashlib.sha256()
        with path.open('rb') as f:
            while chunk := f.read(1024 * 1024):
                h.update(chunk)
        return h.hexdigest()

    def start_partial_receive(case_id, code1, fixture, label_prefix, throttle='6m'):
        sessions.append(case_id)
        items = list(fixture) if isinstance(fixture, (list, tuple)) else [fixture]
        pc = spawn(
            [CROC, '--yes', '--ignore-stdin', '--confirm', '--relay', relay, '--throttleUpload', throttle, 'send', '--no-local', '--', *items],
            f'{label_prefix}-pc1',
            croc_env(code1),
            stdin=subprocess.PIPE,
        )
        cfg = dict(
            id=case_id,
            mode='Croc',
            action='receive',
            code=code1,
            relay=relay,
            confirmSas=True,
            sasDecision='confirm',
            requireSasPrompt=True,
            streamState=True,
            saveFolder='',
            saveFolderLabel='Downloads / DataBeam',
        )
        phone = run_config(cfg, f'{label_prefix}-phone1')
        approve_pc_sas_matching_phone(pc, work / f'{label_prefix}-pc1.log', work / f'{label_prefix}-phone1.log', approve=True)
        end = time.monotonic() + 65
        while time.monotonic() < end:
            s = stream_state(work / f'{label_prefix}-phone1.log')
            if s.get('id') == case_id and s.get('done', 0) >= 8 * 1024 * 1024:
                assert s.get('status') == 'running', 'Transfer completed before partial stop'
                break
            if s.get('id') == case_id and s.get('status') == 'interrupted':
                raise AssertionError(s.get('message'))
            time.sleep(0.15)
        else:
            raise AssertionError(f'{label_prefix}: did not reach 8 MiB partial state')
        adb('shell', 'am', 'force-stop', APP)
        phone.wait(timeout=15)
        stop(pc)
        pc_log = (work / f'{label_prefix}-pc1.log').read_text(encoding='utf-8', errors='replace')
        token = parse_croc_sas_resume_token(pc_log)
        assert token and len(token) == 64, f'Missing PC DATABEAM_SAS_RESUME_TOKEN_V1 in {label_prefix}'
        saved = read_state(ADB, RUNNER)
        states.append(saved)
        assert saved.get('id') == case_id
        assert saved.get('crocSasResumeToken') == token, 'Phone did not save matching crocSasResumeToken'
        assert saved.get('crocPending'), 'Missing crocPending partial Downloads rows'
        return token

    try:
        relay_bin = work / 'croc-relay.exe'
        shutil.copyfile(CROC, relay_bin)
        relay_proc = spawn([relay_bin, 'relay', '--host', '127.0.0.1', '--ports', ','.join(map(str, relay_ports))], 'relay')
        time.sleep(1)
        assert relay_proc.poll() is None, 'Local Croc relay failed to start'
        for port in relay_ports:
            adb('reverse', '--no-rebind', f'tcp:{port}', f'tcp:{port}')
            ports.append(port)

        small = work / 'sas-small.bin'
        small.write_bytes(bytes(i % 251 for i in range(32768)) * 32)
        small_hash = sha256_file(small)

        # 1. Live crocSasDialog Reject (Phone rejects matching SAS words -> transfer aborts cleanly, no Downloads saved).
        c1 = str(uuid.uuid4())
        sessions.append(c1)
        code_rej = 'sas-rej-' + uuid.uuid4().hex[:8]
        pc_rej = spawn(
            [CROC, '--yes', '--ignore-stdin', '--confirm', '--relay', relay, 'send', '--no-local', '--', small],
            'reject-pc',
            croc_env(code_rej),
            stdin=subprocess.PIPE,
        )
        phone_rej = run_config(
            dict(id=c1, mode='Croc', action='receive', code=code_rej, relay=relay, confirmSas=True, sasDecision='reject', requireSasPrompt=True),
            'reject-phone',
        )
        approve_pc_sas_matching_phone(pc_rej, work / 'reject-pc.log', work / 'reject-phone.log', approve=True, tolerate_early_close=True)
        phone_rej.wait(timeout=60)
        stop(pc_rej)
        rej_out = (work / 'reject-phone.log').read_text(encoding='utf-8', errors='replace')
        rej_state = stream_state(rej_out) or read_state(ADB, RUNNER)
        states.append(rej_state)
        assert rej_state.get('status') == 'interrupted', rej_out[-1500:]
        assert 'sas' in rej_state.get('message', '').lower() or '2fa' in rej_state.get('message', '').lower(), rej_state.get('message')
        assert not rej_state.get('published'), 'Rejected 2FA transfer unexpectedly published files'
        assert phone_rej.returncode == 0 and 'INSTRUMENTATION_CODE: 1' in rej_out
        print('PASS 1/6 live crocSasDialog Reject aborted cleanly without saving files', flush=True)

        # 2. Live crocSasDialog Confirm on Croc Receive.
        c2 = str(uuid.uuid4())
        sessions.append(c2)
        code_recv = 'sas-recv-' + uuid.uuid4().hex[:8]
        pc_recv = spawn(
            [CROC, '--yes', '--ignore-stdin', '--confirm', '--relay', relay, 'send', '--no-local', '--', small],
            'recv-pc',
            croc_env(code_recv),
            stdin=subprocess.PIPE,
        )
        phone_recv = run_config(
            dict(
                id=c2,
                mode='Croc',
                action='receive',
                code=code_recv,
                relay=relay,
                confirmSas=True,
                sasDecision='confirm',
                requireSasPrompt=True,
                maxSasPrompts=1,
            ),
            'recv-phone',
        )
        approve_pc_sas_matching_phone(pc_recv, work / 'recv-pc.log', work / 'recv-phone.log', approve=True)
        phone_recv.wait(timeout=70)
        pc_recv.wait(timeout=20)
        recv_out = (work / 'recv-phone.log').read_text(encoding='utf-8', errors='replace')
        recv_state = stream_state(recv_out)
        states.append(recv_state)
        assert 'INSTRUMENTATION_CODE: 0' in recv_out, recv_out[-1500:]
        assert f'download_hash_{small.name}={small_hash}' in recv_out, recv_out[-1500:]
        assert not recv_state.get('crocSasResumeToken'), 'Completed transfer kept crocSasResumeToken'
        print('PASS 2/6 live crocSasDialog Confirm on Croc receive (matching words + SHA-256)', flush=True)

        # 3. Live crocSasDialog Confirm on Croc Send (Phone -> PC).
        c3 = str(uuid.uuid4())
        sessions.append(c3)
        code_send = 'sas-send-' + uuid.uuid4().hex[:8]
        send_dest = work / 'pc-received'
        send_dest.mkdir()
        pc_send = spawn(
            [CROC, '--yes', '--ignore-stdin', '--confirm', '--relay', relay, '--out', send_dest],
            'send-pc',
            croc_env(code_send),
            stdin=subprocess.PIPE,
        )
        phone_send = run_config(
            dict(
                id=c3,
                mode='Croc',
                action='send',
                code=code_send,
                relay=relay,
                fixture=True,
                confirmSas=True,
                sasDecision='confirm',
                requireSasPrompt=True,
                maxSasPrompts=1,
            ),
            'send-phone',
        )
        approve_pc_sas_matching_phone(pc_send, work / 'send-pc.log', work / 'send-phone.log', approve=True)
        phone_send.wait(timeout=70)
        pc_send.wait(timeout=25)
        send_out = (work / 'send-phone.log').read_text(encoding='utf-8', errors='replace')
        send_state = stream_state(send_out)
        states.append(send_state)
        assert 'INSTRUMENTATION_CODE: 0' in send_out, send_out[-1500:]
        assert pc_send.returncode == 0
        got_file = next(send_dest.rglob('smoke-fixture.bin'))
        assert sha256_file(got_file) == small_hash, 'PC received file hash mismatch after 2FA'
        print('PASS 3/6 live crocSasDialog Confirm on Croc send (matching words + SHA-256)', flush=True)

        # Build distinct random payloads for Case 4 (auto-verify), Case 5a (uncheck), and Case 5b (reprompt).
        def make_random_file(name, mib):
            path = work / name
            with path.open('wb') as f:
                for _ in range(mib):
                    f.write(os.urandom(1024 * 1024))
            return path, sha256_file(path)

        large_auto, auto_hash = make_random_file('sas-auto-48MiB.bin', 48)
        large_unchk, _ = make_random_file('sas-unchk-24MiB.bin', 24)
        large_reprompt, reprompt_hash = make_random_file('sas-reprompt-48MiB.bin', 48)

        # 4. History Resume (showCrocResume) with crocSasResumeToken matching peer -> 0 prompts (auto-verified).
        c4 = str(uuid.uuid4())
        token4 = start_partial_receive(c4, 'sas-auto1-' + uuid.uuid4().hex[:6], large_auto, 'auto')
        code4_next = 'sas-auto2-' + uuid.uuid4().hex[:6]
        pc_auto2 = spawn(
            [CROC, '--yes', '--ignore-stdin', '--confirm', '--relay', relay, '--throttleUpload', '20m', 'send', '--no-local', '--', large_auto],
            'auto-pc2',
            croc_env(code4_next, resume_token=token4),
            stdin=subprocess.PIPE,
        )
        phone_auto2 = run_sas_history(
            dict(
                id=c4,
                code=code4_next,
                setVerifyReceive=True,
                requireSavedToken=True,
                confirmSas=True,
                sasDecision='confirm',
                maxSasPrompts=0,
            ),
            'auto-phone2',
        )
        phone_auto2.wait(timeout=130)
        pc_auto2.wait(timeout=20)
        auto_out = (work / 'auto-phone2.log').read_text(encoding='utf-8', errors='replace')
        auto_state = stream_state(auto_out)
        states.append(auto_state)
        assert 'INSTRUMENTATION_CODE: 0' in auto_out, auto_out[-2000:]
        assert 'INSTRUMENTATION_RESULT: sas_count=0' in auto_out, auto_out[-2000:]
        assert f'download_hash_{large_auto.name}={auto_hash}' in auto_out, auto_out[-2000:]
        assert auto_state.get('firstPayloadDone', 0) >= 8 * 1024 * 1024, 'Auto-verified history resume started from zero'
        print(f"PASS 4/6 showCrocResume auto-verified with 0 prompts from {auto_state.get('firstPayloadDone')} bytes", flush=True)

        # 5a. Unchecking 2FA in showCrocResume dialog clears crocSasResumeToken from both state and encrypted history.
        c5a = str(uuid.uuid4())
        start_partial_receive(c5a, 'sas-unchk-' + uuid.uuid4().hex[:6], large_unchk, 'unchk', throttle='6m')
        phone_unchk = run_sas_history(dict(id=c5a, setVerifyReceive=True, uncheckAndAbort=True), 'unchk-phone2')
        phone_unchk.wait(timeout=50)
        unchk_out = (work / 'unchk-phone2.log').read_text(encoding='utf-8', errors='replace')
        assert 'INSTRUMENTATION_CODE: 0' in unchk_out, unchk_out[-2000:]

        # 5b. History Resume (showCrocResume) when peer restarted WITHOUT resume token -> re-prompts 2FA (sas_count=1).
        c5b = str(uuid.uuid4())
        start_partial_receive(c5b, 'sas-re1-' + uuid.uuid4().hex[:6], large_reprompt, 'reprompt', throttle='6m')
        code5_next = 'sas-re2-' + uuid.uuid4().hex[:6]
        pc_re2 = spawn(
            [CROC, '--yes', '--ignore-stdin', '--confirm', '--relay', relay, '--throttleUpload', '20m', 'send', '--no-local', '--', large_reprompt],
            'reprompt-pc2',
            croc_env(code5_next),
            stdin=subprocess.PIPE,
        )
        phone_re2 = run_sas_history(
            dict(
                id=c5b,
                code=code5_next,
                setVerifyReceive=True,
                requireSavedToken=True,
                confirmSas=True,
                sasDecision='confirm',
                requireSasPrompt=True,
                maxSasPrompts=1,
            ),
            'reprompt-phone2',
        )
        approve_pc_sas_matching_phone(pc_re2, work / 'reprompt-pc2.log', work / 'reprompt-phone2.log', approve=True)
        phone_re2.wait(timeout=130)
        pc_re2.wait(timeout=20)
        re_out = (work / 'reprompt-phone2.log').read_text(encoding='utf-8', errors='replace')
        re_state = stream_state(re_out)
        states.append(re_state)
        assert 'INSTRUMENTATION_CODE: 0' in re_out, re_out[-2000:]
        assert 'INSTRUMENTATION_RESULT: sas_count=1' in re_out, re_out[-2000:]
        assert f'download_hash_{large_reprompt.name}={reprompt_hash}' in re_out, re_out[-2000:]
        assert re_state.get('firstPayloadDone', 0) >= 8 * 1024 * 1024, 'Reprompted history resume started from zero'
        print(f"PASS 5/6 showCrocResume uncheck cleared tokens & fresh peer cleanly reprompted (resumed at {re_state.get('firstPayloadDone')} bytes)", flush=True)

        # 6. History Resume (showCrocResume) with 2FA enabled + sender changes payload -> BOTH 2FA (sas_count=1) AND review popup (crocReviewDialog) appear.
        c6 = str(uuid.uuid4())
        rev_old = work / 'rev-old'
        rev_new = work / 'rev-new'
        rev_old.mkdir()
        rev_new.mkdir()
        rev_keep, rev_keep_hash = make_random_file('sas-rev-keep-48MiB.bin', 48)
        rev_edit_old = rev_old / 'sas-rev-edit.bin'
        rev_edit_new = rev_new / 'sas-rev-edit.bin'
        rev_edit_old.write_bytes(os.urandom(128 * 1024))
        rev_edit_new.write_bytes(os.urandom(128 * 1024))
        rev_edit_new_hash = sha256_file(rev_edit_new)
        rev_added = rev_new / 'sas-rev-added.bin'
        rev_added.write_bytes(os.urandom(64 * 1024))
        rev_added_hash = sha256_file(rev_added)
        start_partial_receive(c6, 'sas-rev1-' + uuid.uuid4().hex[:6], [rev_edit_old, rev_keep], 'rev', throttle='6m')
        code6_next = 'sas-rev2-' + uuid.uuid4().hex[:6]
        pc_rev2 = spawn(
            [CROC, '--yes', '--ignore-stdin', '--confirm', '--relay', relay, '--throttleUpload', '20m', 'send', '--no-local', '--', rev_keep, rev_edit_new, rev_added],
            'rev-pc2',
            croc_env(code6_next),
            stdin=subprocess.PIPE,
        )
        phone_rev2 = run_sas_history(
            dict(
                id=c6,
                code=code6_next,
                setVerifyReceive=True,
                requireSavedToken=True,
                confirmSas=True,
                sasDecision='confirm',
                requireSasPrompt=True,
                maxSasPrompts=1,
                reviewDecision='apply',
                streamState=True,
            ),
            'rev-phone2',
        )
        approve_pc_sas_matching_phone(pc_rev2, work / 'rev-pc2.log', work / 'rev-phone2.log', approve=True)
        phone_rev2.wait(timeout=140)
        pc_rev2.wait(timeout=20)
        rev_out = (work / 'rev-phone2.log').read_text(encoding='utf-8', errors='replace')
        rev_state = stream_state(rev_out)
        states.append(rev_state)
        assert 'INSTRUMENTATION_CODE: 0' in rev_out, rev_out[-2000:]
        assert 'INSTRUMENTATION_RESULT: sas_count=1' in rev_out, rev_out[-2000:]
        assert 'INSTRUMENTATION_STATUS: revision_review=' in rev_out, rev_out[-2000:]
        assert f'download_hash_{rev_keep.name}={rev_keep_hash}' in rev_out, rev_out[-2000:]
        assert f'download_hash_{rev_edit_new.name}={rev_edit_new_hash}' in rev_out, rev_out[-2000:]
        assert f'download_hash_{rev_added.name}={rev_added_hash}' in rev_out, rev_out[-2000:]
        assert rev_state.get('firstPayloadDone', 0) >= 8 * 1024 * 1024, 'Revised 2FA history resume started from zero'
        print(f"PASS 6/6 showCrocResume + 2FA + changed payload triggered BOTH 2FA (sas_count=1) and review popup (resumed at {rev_state.get('firstPayloadDone')} bytes)", flush=True)
        passed = True
    finally:
        for p in reversed(procs):
            stop(p)
        for port in ports:
            adb('reverse', '--remove', f'tcp:{port}', check=False)
        adb('shell', 'am', 'force-stop', APP, check=False)
        for s in states:
            if isinstance(s, dict):
                for uri in {*s.get('published', {}).values(), *s.get('crocPending', {}).values()}:
                    if re.fullmatch(r'content://media/(external|external_primary)/downloads/\d+', uri):
                        adb('shell', 'content', 'delete', '--uri', uri, check=False)
                wrapper = s.get('crocWrapper', '')
                if wrapper.endswith('_databeam') and re.fullmatch(r'[A-Za-z0-9_.() -]+', wrapper):
                    adb('shell', shlex.join(['rmdir', f'/sdcard/Download/DataBeam/{wrapper}']), check=False)
        for case in sessions:
            uuid.UUID(case)
            adb('shell', 'run-as', APP, 'rm', '-f', f'files/transfer-records/{case}.json', f'files/transfer-records/{case}.tmp', check=False)
            for suffix in ('', '.review', '.decision', '.revision', '.review.tmp', '.revision.tmp', '.tmp'):
                adb('shell', 'run-as', APP, 'rm', '-f', f'files/croc-resume/{case}.json{suffix}', check=False)
            for parent in ('received', 'blobs'):
                adb('shell', 'run-as', APP, 'rm', '-rf', f'files/{parent}/{case}', check=False)
        for name, data in snapshots.items():
            if data is None:
                adb('shell', 'run-as', APP, 'rm', '-f', 'shared_prefs/' + name, check=False)
            else:
                adb('shell', 'run-as', APP, 'tee', 'shared_prefs/' + name, data=data, check=False)
            adb('shell', 'run-as', APP, 'rm', '-f', 'shared_prefs/' + name + '.bak', check=False)
        for handle in handles:
            handle.close()
        if passed:
            shutil.rmtree(work, ignore_errors=True)
        else:
            for item in work.iterdir():
                if item.is_dir():
                    shutil.rmtree(item, ignore_errors=True)
                elif item.suffix != '.log':
                    item.unlink(missing_ok=True)
        print('Original phone state and Downloads cleaned.', flush=True)


if __name__ == '__main__':
    main()
