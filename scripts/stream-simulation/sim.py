import heapq, itertools, json, os, re, select, socket, struct, subprocess, sys, time
from pathlib import Path

root = Path(__file__).parent
repo = Path(sys.argv[1])
token = 'synthetic-only-test'
wire = struct.Struct('!4sBBHQIHHQIHH')
payload = 1160
session = 0xaabbccddeeff0011

def read_frames(gop):
    data = (root / f'g{gop}.hevc').read_bytes()
    nal = list(re.finditer(rb'\x00\x00(?:\x00)?\x01', data))
    aud = [m.start() for m in nal if ((data[m.end()] >> 1) & 63) == 35]
    assert len(aud) == 240 and aud[0] == 0
    return [data[a:b] for a, b in zip(aud, aud[1:] + [len(data)])]

def datagrams(data, i, gop):
    key = int(i % gop == 0)
    parts = [data[j:j+payload] for j in range(0,len(data),payload)]
    count = len(parts)
    parity = bytearray(payload)
    for part in parts:
        for j, b in enumerate(part): parity[j] ^= b
    for j, part in enumerate(parts + [parity]):
        yield wire.pack(b'MST1',1,1,key | (2 if j == count else 0),session,i,j,count,
                        i*1000000//60,len(data),len(part),0)+part

def run(name, gop, impairment):
    frames = [list(datagrams(x, i, gop)) for i, x in enumerate(read_frames(gop))]
    dropped, lost_at, recovery_at = 0, None, None
    heap, order = [], itertools.count()
    with socket.socket() as server, socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as udp:
        server.bind(('127.0.0.1',0)); server.listen()
        out = root/f'{name}.hevc'
        proc = subprocess.Popen([sys.executable,str(repo/'scripts/smoke-stream.py'),
            '--port',str(server.getsockname()[1]),'--seconds','3.5','--width','1280','--height','720','--no-audio','--strict',
            '--output',str(out),'--report',str(root/f'{name}.json')],
            env=dict(os.environ, MI_STREAM_TOKEN=token),stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        active, clients, start, target, i = None, {}, None, None, 0
        end = time.monotonic()+12
        while time.monotonic() < end and proc.poll() is None:
            now = time.monotonic()
            while start is not None and i < len(frames) and now >= start+i/60:
                due = start+i/60
                for j, packet in enumerate(frames[i]):
                    last = j == len(frames[i])-1
                    if impairment == 'single' and i%7==3 and j==0:
                        dropped += 1; continue
                    if impairment == 'burst' and i==33 and j in (0,1) and not last:
                        dropped += 1; lost_at=i; continue
                    jitter = 0 if impairment=='clean' else (0.002 + (j*13+i*7)%8/1000)
                    heapq.heappush(heap,(due + j*0.00012 + jitter,next(order),packet))
                if lost_at is not None and recovery_at is None and i>lost_at and i%gop==0:
                    recovery_at=i
                i+=1
            while heap and heap[0][0] <= now:
                udp.sendto(heapq.heappop(heap)[2],target)
            for conn in select.select([server,*clients],[],[],0.0006)[0]:
                if conn is server:
                    c,_=server.accept(); clients[c]=bytearray(); continue
                chunk=conn.recv(8192)
                if not chunk:
                    del clients[conn]; conn.close(); continue
                clients[conn].extend(chunk)
                while b'\n' in clients[conn]:
                    line,_,rest=clients[conn].partition(b'\n'); clients[conn]=bytearray(rest)
                    msg=json.loads(line); action=msg['type']; reply=None
                    if action=='start':
                        if msg['token'] != token: reply={'type':'error','message':'invalid token'}
                        elif active is not None: reply={'type':'error','message':'busy'}
                        else:
                            active=conn; target=('127.0.0.1',msg['udp_port'])
                            start=time.monotonic()+0.08
                            reply={'type':'started','session_id':f'{session:016x}'}
                    elif action=='ping': reply={'type':'pong'}
                    elif action=='stop': del clients[conn]; conn.close(); break
                    if reply is not None: conn.sendall(json.dumps(reply).encode()+b'\n')
        for conn in clients: conn.close()
        stdout,stderr=proc.communicate(timeout=3)
        if not (root/f'{name}.json').exists(): raise RuntimeError((stdout,stderr))
    result=json.loads((root/f'{name}.json').read_text())
    assert result['ok'] == (impairment!='burst'), result
    assert result['clean_disconnect'] and result['busy_client_rejected'] and result['invalid_token_rejected']
    assert result['malformed_datagrams']==0 and result['heartbeat_replies']>=1
    if impairment=='single': assert result['fec_recovered_frames']>=dropped>0, result
    if impairment=='burst': assert result['video_gap_events']==1 and dropped==2, result
    expected = read_frames(gop)
    if impairment == 'burst':
        expected = expected[:lost_at] + expected[recovery_at:]
    count = result['video_frames_saved']
    assert out.read_bytes() == b''.join(expected[:count]), 'reassembled HEVC differs from the fixture'
    subprocess.run(['ffmpeg','-v','error','-xerror','-i',str(out),'-f','null','-'],check=True)
    result.update(test_profile=name,source='1280x720 x265 software fixture; UDP/TCP loopback',
                  harness_dropped_datagrams=dropped,
                  scheduled_next_idr_ms=round((recovery_at-lost_at)*1000/60,1) if recovery_at is not None else None,
                  ffmpeg_decode_ok=True, byte_exact=True, measurement_scope='Synthetic HEVC over local TCP/UDP; not hardware or real Wi-Fi latency')
    return result

if __name__ == "__main__":
    results=[run('clean',30,'clean'),run('single-jitter',30,'single'),
             run('burst-g30',30,'burst'),run('burst-g15',15,'burst')]
    (root/'simulation-report.json').write_text(json.dumps(results,indent=2)+'\n')
    for r in results:
        print(r['test_profile'],r['ok'],r['video_arrival_fps'],r['video_frames_saved'],r['fec_recovered_frames'],r['video_gap_events'],r['dependent_frames_discarded'],r['scheduled_next_idr_ms'],r['max_complete_frame_assembly_ms'])
