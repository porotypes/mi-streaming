import struct
from pathlib import Path
import sim
here = Path(__file__).parent
for gop in (15,30):
    frames = sim.read_frames(gop)
    for mode in ('clean','single','burst'):
        trace = []
        for i, frame in enumerate(frames):
            packets = list(sim.datagrams(frame,i,gop))
            for j, packet in enumerate(packets):
                if mode == 'single' and i % 7 == 3 and j == 0: continue
                if mode == 'burst' and i == 33 and j in (0,1) and j < len(packets)-1: continue
                jitter = 0 if mode == 'clean' else 2_000_000 + (j*13+i*7)%8*1_000_000
                trace.append((i*1_000_000_000//60+j*120_000+jitter,packet))
        trace.sort(key=lambda item: item[0])
        dest = here / f'replay-{gop}-{mode}.bin'
        with dest.open('wb') as out:
            out.write(struct.pack('!I',len(trace)))
            for t,p in trace: out.write(struct.pack('!QH',t,len(p))+p)
