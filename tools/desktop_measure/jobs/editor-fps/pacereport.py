"""pacereport.py <run>...: phase_pace's readings and what freereport reads from the recordings, one column a run; the last columns are the means of each build's runs."""
import json,os,re,sys,statistics as st
from freereport import rec
from concurrent.futures import ProcessPoolExecutor as Pool
def main():
    T=sys.argv[1:]
    with Pool(8) as p: D={(t,l):o for t,l,o in p.map(rec,[(t,l) for t in T for l in ('still','moving')])}
    K=list(dict.fromkeys(t.split('-')[0] for t in T))
    for l in ('still','moving'):
        W={}
        for t in T:
            x=json.load(open(f'raw/pace-{t}.json'))[l]; W[t]={'fps, median reading':st.median(x['fps']),'fps, lowest reading':min(x['fps']),'GPU frame':st.median(x['gpu_ms']),'CPU frame':st.median(x['cpu_ms']),'empty readings':x['empty'],'width':x['size'][0],**{k:v for k,v in (D[(t,l)] or {}).items() if k[0]!='_'},**{'GPU '+k:v for k,v in x['passes'].items() if v>=.05}}
        print('##',l,'|'.join(T),'|| means',K)
        for k in dict.fromkeys(k for t in T for k in W[t]):
            v=[W[t].get(k) for t in T]; m=[st.mean([W[t][k] for t in T if t.split('-')[0]==b and W[t].get(k) is not None] or [float('nan')]) for b in K]
            if k.startswith('GPU ') and k!='GPU frame' and not k.startswith('GPU busy') and len(K)>1 and not re.search(os.environ.get('PACE_ALWAYS','VoxelChunks'),k) and not max(m)-min(m)>=.05: continue
            print(f'| {k} | '+' | '.join('-' if x is None else f'{x:.2f}' for x in v)+' || '+' | '.join(f'{x:.2f}' for x in m))
if __name__=='__main__': main()
