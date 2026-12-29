// Draws what flame.rs added up. The page has <section id="flame">, and flame(...) gets the numbers. Uses nothing else of the page.
(()=>{const NS='http://www.w3.org/2000/svg',ROW=22,home=document.getElementById('flame');
const el=(tag,at={},...kids)=>{const e=tag.startsWith('svg:')?document.createElementNS(NS,tag.slice(4)):document.createElement(tag);for(const k in at)e.setAttribute(k,at[k]);e.append(...kids);return e};
home.before(el('style',{},`
#flame{--f:#fff;--fi:#191919;--fi2:#666;--fl:#e7e7e7;--fp:#257de0;--fb:#f47230;--fr:#00b894;--fw:#9a9a9a;background:var(--f);color:var(--fi);border:1px solid var(--fl);border-radius:8px;padding:16px;margin:0 0 16px;font:14px/1.45 system-ui,"Segoe UI",sans-serif;letter-spacing:normal}
@media (prefers-color-scheme:dark){#flame{--f:#191919;--fi:#efefef;--fi2:#9c9c9c;--fl:#303030;--fp:#338ced;--fb:#e76624;--fr:#00a888;--fw:#777}}
#flame[data-from=page]{--f:#191919;--fi:#efefef;--fi2:#9c9c9c;--fl:#303030;--fp:#338ced;--fb:#e76624;--fr:#00a888;--fw:#777}
#flame h2{font-size:15px;margin:0;color:inherit}#flame p{margin:4px 0 0;color:var(--fi2)}#flame .row{display:flex;flex-wrap:wrap;gap:8px 20px;align-items:center;margin:12px 0}
#flame fieldset{display:inline-flex;border:1px solid var(--fl);border-radius:6px;padding:0;margin:0;overflow:hidden}#flame legend{position:absolute;clip-path:inset(50%);width:1px;height:1px;overflow:hidden}
#flame button{font:inherit;color:var(--fi);background:none;border:0;border-radius:0;padding:5px 12px;cursor:pointer}#flame button:hover{background:color-mix(in srgb,var(--fi) 7%,var(--f))}#flame button[aria-pressed=true]{background:color-mix(in srgb,var(--fi) 13%,var(--f));font-weight:600}
#flame button:focus-visible{outline:2px solid var(--fi);outline-offset:-2px}#flame .big{font-size:26px;font-weight:600;line-height:1.2}#flame .key{display:inline-flex;gap:7px;align-items:center;color:var(--fi2)}#flame .key i{width:12px;height:12px;border-radius:3px}
#flame .p{--c:var(--fp)}#flame .b{--c:var(--fb)}#flame .r{--c:var(--fr)}#flame .w{--c:var(--fw)}#flame .key i{background:color-mix(in srgb,var(--c) 45%,var(--f));border:1px solid var(--c)}
#flame svg{display:block;width:100%}#flame svg g{cursor:pointer}#flame svg rect{fill:color-mix(in srgb,var(--c) 38%,var(--f))}#flame svg g:hover rect{fill:color-mix(in srgb,var(--c) 60%,var(--f))}#flame svg g:focus{outline:none}#flame svg g:focus rect{stroke:var(--fi);stroke-width:2}
#flame svg text{fill:var(--fi);font-size:12px;pointer-events:none}#flame .above rect{opacity:.55}#flame details{margin:12px 0 0;padding:0;border:0;background:none}#flame summary{cursor:pointer;font-weight:600}#flame .scroll{overflow-x:auto}#flame table{border-collapse:collapse;width:100%;table-layout:auto;margin-top:8px;font-variant-numeric:tabular-nums}
#flame td,#flame th{border-top:1px solid var(--fl);padding:5px 10px;text-align:right;font-weight:400;width:auto;white-space:nowrap}#flame td:first-child,#flame th:first-child{text-align:left;white-space:normal;overflow-wrap:anywhere;width:100%}#flame th{color:var(--fi2)}
#flametip{position:fixed;pointer-events:none;display:none;z-index:9;max-width:380px;background:#fff;color:#191919;border:1px solid #ddd;border-radius:6px;padding:8px 10px;box-shadow:0 4px 16px #0003;font:13px/1.45 system-ui,"Segoe UI",sans-serif;overflow-wrap:anywhere}#flametip b{display:block}
@media (prefers-color-scheme:dark){#flametip{background:#262626;color:#efefef;border-color:#444}}`));
const tipBox=el('div',{id:'flametip',role:'status'});document.body.append(tipBox);
const bytes=n=>n>=2**30?(n/2**30).toFixed(n<10*2**30?2:1)+' GB':n>=2**20?(n/2**20).toFixed(0)+' MB':Math.ceil(n/1024)+' KB';
const secs=s=>s>=3600?`${Math.floor(s/3600)} h ${Math.round(s%3600/60)} min`:s>=100?`${Math.floor(s/60)} min ${Math.round(s%60)} s`:s>=10?s.toFixed(0)+' s':s.toFixed(1)+' s';
const part=x=>x<.001?'<0.1%':(x*100).toFixed(1)+'%',day=x=>new Date(x).toLocaleString([],{dateStyle:'medium',timeStyle:'short'});
const WHAT={time:['Seconds',secs],moved:['GB read and written',bytes],disk:['GB on the drive',bytes]},WHERE={'':'Everything',Builds:'Only builds'};
const KIND={p:'The pipeline itself',b:'Compilers and builds',r:'Other programs',w:'Waiting'},DISK={b:'Builds (target folders)',r:'Everything else'};
let D,what='time',where='',path=[],wide=0;const pen=document.createElement('canvas').getContext('2d');
const fit=(t,room)=>{pen.font='12px system-ui,"Segoe UI",sans-serif';if(pen.measureText(t).width<=room)return t;let n=t.length;while(n>0&&pen.measureText(t.slice(0,n)+'…').width>room)n--;return n>2?t.slice(0,n)+'…':''};
function tip(at,x,above,total){const f=WHAT[what][1],lines=[`${f(x[2])}, ${part(x[2]/total)} of everything shown`];
  if(above)lines.push(`${part(x[2]/above[2])} of ${above[0]||'everything'}`);if(what=='moved')lines.push(`read ${bytes(x[4][0])}, written ${bytes(x[4][1])}`);
  tipBox.replaceChildren(el('b',{},x[0]||'Everything'),...lines.map(l=>el('div',{},l)));tipBox.style.display='block';const r=tipBox.getBoundingClientRect();
  tipBox.style.left=Math.max(8,Math.min(at.x+14,innerWidth-r.width-8))+'px';tipBox.style.top=(at.y+18+r.height>innerHeight?Math.max(8,at.y-r.height-10):at.y+18)+'px'}
const hide=()=>tipBox.style.display='none';
function picks(name,all,now,set){const f=el('fieldset',{},el('legend',{},name));for(const [k,v] of Object.entries(all)){const b=el('button',{type:'button','aria-pressed':k==now},v);b.onclick=()=>{set(k);path=[];hide();draw();home.querySelector(`button[aria-pressed=true]`)};f.append(b)}return f}
function draw(){const top=D[what+where],f=WHAT[what][1],open=home.querySelector('details')?.open,nodes=[top];
  for(const name of path){const next=nodes.at(-1)[3].find(x=>x[0]==name);if(!next)break;nodes.push(next)}path=nodes.slice(1).map(x=>x[0]);
  const at=nodes.at(-1),bar=el('div',{class:'row'});
  const choices=D.recovery?{time:'Seconds',disk:'Selected file sizes'}:Object.fromEntries(Object.entries(WHAT).map(([k,v])=>[k,v[0]]));
  bar.append(picks('What to show',choices,what,k=>what=k));
  if(!D.recovery)bar.append(picks('Where',WHERE,where,k=>where=k));
  const head=el('div',{},el('h2',{},'Where the time and the data go'));
  const says=!top[2]?(what=='disk'?'Nobody has looked at the drive yet. It is done after 30 seconds of work.':where?'No builds were measured yet.':'Nothing was measured yet. It starts by itself with the next command.')
    :what=='time'?`${where?'in builds':'of work'}, in ${D.commands.toLocaleString('en-US')} command${D.commands==1?'':'s'} since ${day(D.since)}. When several things run at the same time, they share each second.`
    :what=='moved'?`read and written${where?' by builds':''} since ${day(D.since)}. The same file counts every time.`:`on the drive${where?' from builds, which cargo can make again':''}, seen ${D.looked?day(D.looked):'never'}.`;
  head.append(bar);if(top[2])head.append(el('div',{class:'big'},f(top[2])));head.append(el('p',{},says));const out=[head];
  if(top[2]){const used=new Set,W=Math.max(200,wide),rows=[],svg=el('svg:svg',{role:'group','aria-label':'Flame graph. Each block lies below what started it, and its width is its share.'});
    const put=(x,left,width,y,above,trail,cls)=>{if(width<1.5)return;used.add(x[1]);rows[y]=1;const label=fit(`${x[0]||'Everything'}  ${f(x[2])}`,width-10)||fit(x[0]||'All',width-10);
      const g=el('svg:g',{class:(x[1]||'w')+(cls||''),tabindex:0,role:'button','aria-label':`${x[0]||'Everything'}, ${f(x[2])}, ${part(x[2]/top[2])}`},el('svg:rect',{x:left,y:y*ROW,width:Math.max(1,width-1.5),height:ROW-2,rx:3}));
      if(label)g.append(el('svg:text',{x:left+5,y:y*ROW+14},label));g.onpointermove=e=>tip(e,x,above,top[2]);g.onpointerleave=hide;g.onblur=hide;
      g.onfocus=()=>{if(g.matches(':focus-visible')){const r=g.getBoundingClientRect();tip({x:r.x,y:r.bottom-10},x,above,top[2])}};const go=()=>{path=trail;hide();draw()};g.onclick=go;g.onkeydown=e=>{if(e.key=='Enter'||e.key==' '){e.preventDefault();go()}if(e.key=='Escape'){path=path.slice(0,-1);draw()}};
      svg.append(g)};
    nodes.slice(0,-1).forEach((x,i)=>put(x,0,W,i,nodes[i-1],path.slice(0,i),' above'));
    const down=(x,left,y,above,trail)=>{const width=x[2]/at[2]*W;put(x,left,width,y,above,trail);if(width>=1.5)for(const c of x[3]){down(c,left,y+1,x,[...trail,c[0]]);left+=c[2]/at[2]*W}};
    down(at,0,nodes.length-1,nodes.at(-2),path);svg.setAttribute('viewBox',`0 0 ${W} ${rows.length*ROW}`);svg.setAttribute('height',rows.length*ROW);
    const names=what=='disk'?DISK:KIND,legend=el('div',{class:'row'},...Object.entries(names).filter(([k])=>used.has(k)).map(([k,v])=>el('span',{class:'key '+k},el('i'),v)));
    if(path.length){const b=el('button',{type:'button'},'Show all again');b.onclick=()=>{path=[];draw()};legend.append(el('fieldset',{},b))}else legend.append(el('span',{class:'key'},'Click a block to look inside it.'));
    const sums=new Map,walk=(x,above)=>{let own=x[2];for(const c of x[3]){own-=c[2];walk(c,x)}if(own>0&&x!==top){const k=what=='disk'&&x[0].startsWith('.')&&above[0]?`${above[0]} ${x[0]}`:x[0];sums.set(k,(sums.get(k)||0)+own)}};walk(top);
    const line=(r,k)=>el('tr',{},...r.map(v=>el(k,{},v))),table=el('table',{},line(['By itself, without what it started',WHAT[what][0],'Share'],'th'),...[...sums].sort((a,b)=>b[1]-a[1]).slice(0,25).map(([k,v])=>line([k,f(v),part(v/top[2])],'td')));
    const more=el('details',open?{open:''}:{},el('summary',{},'The 25 biggest, as a table'),el('div',{class:'scroll'},table));out.push(legend,svg,more)}
  const had=document.activeElement,label=home.contains(had)&&(had.getAttribute('aria-label')||had.textContent);home.replaceChildren(...out);
  if(label)[...home.querySelectorAll('button,g[tabindex]')].find(x=>(x.getAttribute('aria-label')||x.textContent)==label)?.focus({preventScroll:true})}
const none=()=>['','',0,[],[0,0]];D={commands:0,since:null};for(const k of ['time','moved','disk'])D[k]=D[k+'Builds']=none();
window.flame=d=>{if(d.at==D.at)return;if(!!D.recovery!==!!d.recovery){path=[];what='time';where=''}D=d;if(!home.matches(':active')){hide();draw()}};
new ResizeObserver(e=>{const w=Math.floor(e[0].contentRect.width);if(w!=wide){wide=w;draw()}}).observe(home);
// On a progress page the numbers come from a file that a run writes again and again.
if(home.dataset.from!='page'){const load=()=>{const s=el('script',{src:'.rom2rust/flame/flame.js?'+Date.now()});s.onload=s.onerror=()=>s.remove();document.head.append(s)};load();setInterval(load,10000)}
})();
