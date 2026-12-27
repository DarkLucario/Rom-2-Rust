// Draws what features.rs found. The page has <section id="features">, and drawFeatures(...) gets everything that the page knows. Uses its colours.
(()=>{const NS='http://www.w3.org/2000/svg',home=document.getElementById('features'),STATES=['done','part','blocked','todo'];
const SAYS={done:'done',part:'not fully compared',blocked:'blocked',todo:'to do'};
const el=(tag,at={},...kids)=>{const e=tag.startsWith('svg:')?document.createElementNS(NS,tag.slice(4)):document.createElement(tag);for(const k in at)e.setAttribute(k,at[k]);e.append(...kids);return e};
const fmt=n=>n.toLocaleString('en-US'),cardsOf=n=>`${fmt(n)} card${n==1?'':'s'}`;
home.before(el('style',{},`
#features .plan{position:relative}#features h3{font-size:12px;font-weight:600;color:var(--ink2);margin:14px 0 6px}
#features .tiles{display:grid;grid-template-columns:repeat(auto-fill,minmax(168px,1fr));gap:10px}
#features button{font:inherit;color:var(--ink);text-align:left;background:var(--page);border:1px solid var(--line);border-radius:6px;padding:8px 10px;cursor:pointer;min-width:0;position:relative;z-index:1}
#features button:hover{border-color:var(--ink2)}#features button:focus-visible{outline:2px solid var(--ink);outline-offset:1px}
#features button b{display:block;font-weight:600;overflow-wrap:anywhere}#features button span{color:var(--ink2);font-size:12px}
#features .on{border-color:var(--ink);box-shadow:0 0 0 1px var(--ink)}#features .near{border-color:var(--ink2)}#features .far>*{opacity:.45}
#features .state{display:flex;gap:2px;height:6px;margin:6px 0 4px}#features .state i{min-width:3px;border-radius:2px}
#features i.done{background:var(--done)}#features i.part{background:var(--part)}#features i.blocked{background:var(--blocked)}#features i.todo{background:var(--todo)}
#features svg{position:absolute;inset:0;width:100%;height:100%;pointer-events:none;overflow:visible;z-index:0}#features path{fill:none;stroke:var(--ink);stroke-width:1.5;opacity:.6}#features path.back{stroke-dasharray:4 4}
#features .more{margin-top:14px;border-top:1px solid var(--line);padding-top:12px}#features .more p{margin:0 0 6px}#features .files{columns:280px;margin:6px 0 0}#features .files li{border:0;padding:1px 0;break-inside:avoid;font-size:12px}`));
let D,picked=null,tiles=[];
function facts(){const F=D.features,all=F.list.map(f=>({...f,cards:[],needs:[],back:[]}));
  D.cards.forEach((c,i)=>{const s=(D.status[c[0]]||{}).s;all[F.of[i]].cards.push({file:c[1],s:STATES.includes(s)?s:'todo'})});
  for(const [a,b,n] of F.links){all[a].needs.push([b,n]);all[b].back.push([a,n])}
  for(const f of all){f.count=Object.fromEntries(STATES.map(s=>[s,f.cards.filter(c=>c.s==s).length]));for(const l of [f.needs,f.back])l.sort((x,y)=>y[1]-x[1])}return all}
const told=f=>f.count.done==f.cards.length?`all ${cardsOf(f.cards.length)} done`:`${fmt(f.count.done)} of ${cardsOf(f.cards.length)} done`+(f.count.blocked?`, ${fmt(f.count.blocked)} blocked`:'');
function draw(){const all=facts(),whole=all.filter(f=>f.count.done==f.cards.length).length,at=document.activeElement&&home.contains(document.activeElement)?document.activeElement.dataset.name:null;
  if(!all.some(f=>f.name==picked))picked=null;
  const head=el('div',{class:'head'},el('h2',{},'Features'),el('span',{class:'muted'},`${fmt(whole)} of ${fmt(all.length)} complete. Click one to see what it needs.`)),plan=el('div',{class:'plan'});tiles=[];
  for(const group of new Set(all.map(f=>f.group))){const grid=el('div',{class:'tiles'});
    all.forEach((f,i)=>{if(f.group!=group)return;const bar=el('div',{class:'state','aria-hidden':'true'},...STATES.filter(s=>f.count[s]).map(s=>el('i',{class:s,style:`flex:${f.count[s]}`,title:`${fmt(f.count[s])} ${SAYS[s]}`})));
      const b=el('button',{type:'button','data-name':f.name,'aria-pressed':f.name==picked},el('b',{},f.name),bar,el('span',{},told(f)));b.onclick=()=>{picked=picked==f.name?null:f.name;draw()};tiles[i]=b;grid.append(b)});
    plan.append(el('h3',{},group),grid)}
  const kids=[head,plan],me=all.findIndex(f=>f.name==picked);
  if(me>=0){const f=all[me],near=new Set([...f.needs,...f.back].map(x=>x[0]));tiles.forEach((t,i)=>t.classList.add(i==me?'on':near.has(i)?'near':'far'));plan.append(el('svg:svg',{'aria-hidden':'true'}));
    const list=(title,l,none)=>el('p',{},el('b',{},title+' '),l.length?l.map(([i,n])=>`${all[i].name} (${fmt(n)})`).join(', '):none),by=new Map;
    for(const c of f.cards){const was=by.get(c.file);if(was==null||STATES.indexOf(c.s)>STATES.indexOf(was))by.set(c.file,c.s)}
    const files=[...by].sort((a,b)=>STATES.indexOf(b[1])-STATES.indexOf(a[1])||(a[0]<b[0]?-1:1)),ul=el('ul',{class:'files'},...files.slice(0,60).map(([name,s])=>el('li',{},s=='done'?name:`${name} (${SAYS[s]})`)));
    if(files.length>60)ul.append(el('li',{class:'muted'},`and ${fmt(files.length-60)} more files`));
    kids.push(el('div',{class:'more'},el('p',{},el('b',{},f.name+': '),STATES.filter(s=>f.count[s]).map(s=>`${fmt(f.count[s])} ${SAYS[s]}`).join(', ')),
      list('Needs',f.needs,'nothing else.'),list('Needed by',f.back,'nothing else.'),el('p',{class:'muted'},'Full line: it needs that feature. Dashed line: only that feature needs it. The number says how many cards do. Only the eight strongest get a line.'),ul))}
  home.replaceChildren(...kids);home.hidden=!all.length;lines(all,me);if(at)[...home.querySelectorAll('button')].find(b=>b.dataset.name==at)?.focus({preventScroll:true})}
const strongest=f=>[...new Set([...f.needs,...f.back].sort((a,b)=>b[1]-a[1]).map(x=>x[0]))].slice(0,8); // more lines would hide each other, the text below names them all
function lines(all,me){const svg=home.querySelector('.plan>svg');if(!svg||me<0)return;const o=svg.getBoundingClientRect(),mid=i=>{const r=tiles[i].getBoundingClientRect();return[r.x-o.x+r.width/2,r.y-o.y,r.height]};
  const [x,y,h]=mid(me),needs=new Set(all[me].needs.map(n=>n[0]));svg.replaceChildren(...strongest(all[me]).map(i=>{const [a,b,k]=mid(i),down=b>y+h/2,level=Math.abs(b-y)<h/2;
    const y1=down&&!level?y+h:y,y2=level?b:down?b:b+k,bend=level?-28:(y2-y1)/2;return el('svg:path',{d:`M${x} ${y1}C${x} ${y1+bend} ${a} ${level?y2+bend:y2-bend} ${a} ${y2}`,class:needs.has(i)?'':'back'})}))}
window.drawFeatures=d=>{if(!d.features)return;D=d;draw()};
new ResizeObserver(()=>{if(D&&picked)lines(facts(),D.features.list.findIndex(f=>f.name==picked))}).observe(home)})();
