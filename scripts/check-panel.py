"""Local control API checks. --exercise-tv installs/starts/stops the authorized TV."""
import argparse, json, pathlib, time, urllib.request, urllib.error, urllib.parse
ROOT = pathlib.Path(__file__).resolve().parent.parent
parser=argparse.ArgumentParser()
parser.add_argument('--exercise-tv',action='store_true')
parser.add_argument('--start-only',action='store_true')
args=parser.parse_args()
url=(ROOT/'.mi-streaming/panel-url').read_text().strip()
parts=urllib.parse.urlsplit(url)
base=f'{parts.scheme}://{parts.netloc}'
token=urllib.parse.parse_qs(parts.fragment)['token'][0]
def call(path,body=None,auth=True,origin=None):
    headers={'Content-Type':'application/json'}
    if auth: headers['X-Mi-Token']=token
    if origin: headers['Origin']=origin
    request=urllib.request.Request(base+path,data=None if body is None else json.dumps(body).encode(),headers=headers)
    try:
        with urllib.request.urlopen(request,timeout=130) as response: return response.status,json.load(response)
    except urllib.error.HTTPError as e: return e.code,json.load(e)
assert call('/api/status',auth=False)[0]==401
assert call('/api/status',origin='https://example.com')[0]==403
assert call('/api/unknown',{})[0]==404
code,status=call('/api/status'); assert code==200 and status['adb_available'] and status['apk_available']
invalid=dict(status['settings'],tv_ip='192.168.31.184;reboot')
assert call('/api/settings',invalid)[0]==400
assert call('/api/status')[1]['settings']==status['settings']
report={'unauthorized_rejected':True,'foreign_origin_rejected':True,'unknown_action_rejected':True,'invalid_settings_rejected':True,'settings':status['settings']}
if args.exercise_tv or args.start_only:
    for action in ['connect','install','start']:
        code,result=call('/api/'+action,{})
        if code!=200: raise RuntimeError(f'{action}: {result.get("error")}')
        report[action]=True
    deadline=time.monotonic()+15
    while time.monotonic()<deadline and not call('/api/status')[1]['streaming']: time.sleep(.25)
    assert call('/api/status')[1]['streaming'], 'TV did not connect after provisioning'
    report['streaming_confirmed']=True
    if not args.start_only:
        time.sleep(5)
        assert call('/api/stop',{})[0]==200
        deadline=time.monotonic()+5
        while time.monotonic()<deadline and call('/api/status')[1]['streaming']:time.sleep(.25)
        assert not call('/api/status')[1]['streaming']
        report['stop_confirmed']=True
print(json.dumps(report,ensure_ascii=False,indent=2))
(ROOT/'artifacts/panel-smoke.json').write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf-8')
