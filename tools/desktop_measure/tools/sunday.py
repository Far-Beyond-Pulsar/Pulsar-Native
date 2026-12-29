"""sunday.py <project>: sets the sun to day in the 8 test levels of OUR COPY, by exact text replacement; keeps each original beside it as <name>.level.night."""
import os,shutil,sys
R=sys.argv[1]; assert os.path.normcase(R).replace('\\','/').startswith('d:/pulsar-builds/'), 'only in our copy'
import re
pat=re.compile(rb'-21\.824186(\s*,\s*)104\.4915(\s*,\s*)-124\.80823')
for n in 'intel_sponza sponza intel_sponza_candles intel_sponza_flood intel_sponza_ivy intel_sponza_knight intel_jungle_ruins zeroday'.split():
    p=f'{R}/scene/{n}.level'; b=open(p,'rb').read(); c=len(pat.findall(b))
    if c!=1: print(n,'found',c,'times, NOT changed'); continue
    shutil.copy2(p,p+'.night'); open(p,'wb').write(pat.sub(rb'-21.824192\g<1>104.4915\g<2>2.1917775',b)); print(n,'day')
