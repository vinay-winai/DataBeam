"""Battery-powered receive: start through the app UI, then survive USB removal (or --simulate-unplug)."""
from pathlib import Path
import argparse,subprocess,sys,os,time,json,hashlib,uuid,re,shlex,xml.etree.ElementTree as ET,psutil
from _e2e_state import _service_active, assert_idle, read_state
sys.stdout.reconfigure(encoding='utf-8')
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--simulate-unplug',action='store_true',help='Simulate battery unplug via dumpsys battery unplug (always reset in finally)')
ARGS=parser.parse_args()
R=Path(__file__).resolve().parents[2];W=R/'android/.tools/smoke';A=os.environ.get('ADB','X:/asproj/platform-tools/adb.exe');P=os.environ.get('DATABEAM_TEST_PACKAGE','com.vinaywinai.databeam.preview');RUNNER=P+'.test/com.vinaywinai.databeam.SmokeInstrumentation'
C=str(R/'target/croc-bundle/x86_64-pc-windows-msvc/croc.exe');fixture=W/'background-512MiB.bin'
if not fixture.is_file():raise SystemExit(f'Missing fixture: {fixture} (run background_smoke.py first)')
token=uuid.uuid4().hex[:8];code='battery-'+token
while int.from_bytes(hashlib.sha256(code.encode()).digest(),'big')%2520!=0:code+='x'
def adb(*args,check=True):return subprocess.run([A,*args],capture_output=True,text=True,encoding='utf-8',errors='replace',check=check,timeout=15).stdout
def state():
 return read_state(A,RUNNER)
def ui():
 adb('shell','uiautomator','dump','/sdcard/databeam-battery-ui.xml');return ET.fromstring(adb('exec-out','cat','/sdcard/databeam-battery-ui.xml'))
def click(predicate,last=False):
 nodes=[n for n in ui().iter('node') if predicate(n)]
 if not nodes:raise AssertionError('UI control not found')
 node=nodes[-1 if last else 0];x1,y1,x2,y2=map(int,re.findall(r'\d+',node.get('bounds')))
 adb('shell','input','tap',str((x1+x2)//2),str((y1+y2)//2))
with fixture.open('rb') as file:expected=hashlib.file_digest(file,'sha256').hexdigest()
record=dict(code=code,expected_sha256=expected,source=str(fixture),unplugged=False,simulated_unplug=ARGS.simulate_unplug)
def journal():
 (W/('battery-'+token+'-events.json')).write_text(json.dumps(record,indent=2),encoding='utf-8')
log=(W/('battery-'+token+'-sender.log')).open('w',encoding='utf-8')
sender=None;paused=False;battery_simulated=False
try:
 assert_idle(A,RUNNER,app_id=P)
 sender=subprocess.Popen([C,'--yes','--ignore-stdin','--relay','1.getcroc.com:9009','--throttleUpload','10m','send','--',str(fixture)],env=dict(os.environ,CROC_SECRET=code),stdout=log,stderr=log)
 adb('shell','am','start','-n',P+'/.MainActivity')
 click(lambda n:n.get('text')=='Receive' and n.get('class')=='android.widget.Button')
 click(lambda n:n.get('class')=='android.widget.Spinner')
 click(lambda n:n.get('text')=='Croc')
 click(lambda n:n.get('hint','') in ('Paste a Croc code','Paste a code or Sendme ticket'))
 adb('shell','input','keycombination','113','29');adb('shell','input','keyevent','67')
 adb('shell','input','text',shlex.quote(code));adb('shell','input','keyevent','4')
 entered=next(n.get('text') for n in ui().iter('node') if n.get('hint','') in ('Paste a Croc code','Paste a code or Sendme ticket'))
 assert entered==code,'UI input did not replace the previous sharing code'
 click(lambda n:n.get('text')=='Start download' and n.get('class')=='android.widget.Button')
 deadline=time.monotonic()+45
 while time.monotonic()<deadline:
  notifications=adb('shell','dumpsys','notification','--noredact')
  records=re.split(r'(?=NotificationRecord\()',notifications)
  ours=next((part for part in records if 'pkg='+P+' ' in part[:400]),'')
  if ours and ('android.progress' in ours or 'progress=' in ours):
   pct=re.search(r'progress=(\d+)',ours)
   if pct and int(pct.group(1))>=3:break
  ui_text=' '.join(n.get('text','') for n in ui().iter('node'))
  if 'stopped' in ui_text.lower() or 'interrupted' in ui_text.lower():raise AssertionError('Transfer stopped before unplugging')
  time.sleep(.5)
 else:raise AssertionError('No live payload progress before unplugging')
 # Save only our notification record, never other apps' notification contents.
 (W/('battery-'+token+'-notification.txt')).write_text(ours.split('\n\n',1)[0][:10000],encoding='utf-8')
 adb('shell','input','keyevent','3');adb('shell','input','keyevent','223')
 if ARGS.simulate_unplug:
  battery_simulated=True
  adb('shell','dumpsys','battery','unplug')
  record['unplugged']=True;journal()
  print('SIMULATED_UNPLUG: dumpsys battery unplug active; phone locked; continuing transfer.',flush=True)
 else:
  psutil.Process(sender.pid).suspend();paused=True
  record['sender_paused_until_usb_removed']=True
  journal()
  print('READY_TO_UNPLUG: sender paused until USB is removed; phone locked; progress notification verified.',flush=True)
 deadline=time.monotonic()+260;disconnected_at=None;completed=False
 while time.monotonic()<deadline:
  connected=adb('get-state',check=False).strip()=='device'
  if not ARGS.simulate_unplug and not connected and disconnected_at is None:
   disconnected_at=time.monotonic();record['unplugged']=True
   journal()
   psutil.Process(sender.pid).resume();paused=False
   print('USB_DISCONNECTED: sender resumed; continuing on battery.',flush=True)
  if sender.poll() is not None:
   assert sender.returncode==0,'Desktop sender failed; inspect sender log'
   if not completed:
    completed=True;record['sender_finished_on_battery']=ARGS.simulate_unplug or not connected
    journal()
    if not ARGS.simulate_unplug:print('TRANSFER_FINISHED: reconnect USB for saved-file verification.',flush=True)
   if connected and not _service_active(A,P,assume_active_on_error=True):
    saved=state()
    if saved.get('code') not in (None,'',code):
     raise AssertionError('Unexpected active session')
    if saved.get('status')=='complete':
     record.update(id=saved.get('id'),route=saved.get('route'));break
    if saved.get('status')=='interrupted':raise AssertionError(saved.get('message'))
  time.sleep(1)
 else:raise AssertionError('Battery test/reconnection deadline exceeded')
 assert record['unplugged'] and record['sender_finished_on_battery'],'Cable was not disconnected until completion'
 published=saved.get('published',{});assert published,'Automatic save missing'
 for relative,uri in published.items():
  info=adb('shell',shlex.join(['content','query','--uri',uri,'--projection','_data']))
  path=info.partition('_data=')[2].strip();assert path.startswith('/storage/'),info
  actual=adb('shell',shlex.join(['sha256sum',path])).split()[0]
  assert actual==expected,'Saved download hash mismatch'
 record.update(status='PASS',saved_files=list(published),sha256=expected,route=saved.get('route'))
 (W/('battery-'+token+'-verified.json')).write_text(json.dumps(record,indent=2),encoding='utf-8')
 mode_label='simulated battery unplug' if ARGS.simulate_unplug else 'physical USB unplug'
 print(f'PASS {mode_label}, locked-screen battery transfer, foreground progress notification, automatic saving and SHA256',expected,flush=True)
finally:
 try:
  if battery_simulated:adb('shell','dumpsys','battery','reset')
 except Exception as exc:
  print(f'WARNING: dumpsys battery reset failed: {exc}',flush=True)
 finally:
  if paused and sender is not None and sender.poll() is None:psutil.Process(sender.pid).resume()
  if sender is not None and sender.poll() is None:sender.terminate()
  log.close()
