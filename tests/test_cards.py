import json,struct,sys,tempfile,unittest
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from unittest import mock
from pipeline import batch, cards as s, intake as ia

class Split(unittest.TestCase):
    def setUp(self):
        self.t=tempfile.TemporaryDirectory(); self.r=Path(self.t.name)/'src'; self.r.mkdir(); self.w=Path(self.t.name)/'work'
    def tearDown(self): self.t.cleanup()
    def put(self,n,t): (self.r/n).parent.mkdir(parents=True,exist_ok=True); (self.r/n).write_text(t,'utf8')
    def game(self):
        self.put('a_main.c','#include "math.h"\nint run_game(int x)\n{\n    return clamp_it(x) + 1;\n}\n')
        self.put('z_math.c','int clamp_it(int v)\n{\n    if (v > 9) { return 9; }\n    return v;\n}\n')
        self.put('draw.c','void draw_all(void)\n{\n    REG_DISPCNT = 1; REG_BG0CNT = 2; REG_BLDCNT = run_game(1);\n}\n')
        self.put('table.c','const short gCurve[] = {\n'+'    1, 2, 3, 4,\n'*50+'};\n')
    def cards(self,b=5000): return s.make_cards(self.r,b)

    def test_every_line_is_in_exactly_one_card(self):
        self.put('big.c',''.join(f'int f{i}(int a)\n{{\n    if (a) {{ return {i}; }}\n    return a;\n}}\n\n' for i in range(300)))
        cs=self.cards(300); lines=[n for c in cs for n in range(c['lines'][0],c['lines'][1]+1)]
        self.assertEqual(sorted(lines),list(range(1,len(lines)+1))); self.assertGreater(len(cs),10)
        self.assertTrue(all(c['tokens']<=310 for c in cs))
    def test_functions_are_not_cut(self):
        self.put('x.c',''.join(f'int f{i}(int a)\n{{\n    a += {i};\n\n    return a;\n}}\n' for i in range(60)))
        text=(self.r/'x.c').read_text().split('\n')
        for c in self.cards(100):
            body='\n'.join(text[c['lines'][0]-1:c['lines'][1]]); self.assertEqual(body.count('{'),body.count('}'),c['id'])
    def test_unbalanced_preprocessor_branches_recover(self):
        self.put('p.c','int a(int x)\n{\n#if ONE\n    if (x) {\n#else\n    if (!x) {\n#endif\n        x++;\n    }\n    return x;\n}\n'+''.join(f'int g{i}(void)\n{{\n    return {i};\n}}\n' for i in range(40)))
        self.assertGreater(len(self.cards(100)),4)
    def test_java_methods_split_inside_the_class(self):
        self.put('G.java','package g;\npublic class G {\n'+''.join(f'    public int m{i}(int a) {{\n        return a * {i};\n    }}\n' for i in range(80))+'}\n')
        cs=self.cards(200); self.assertGreater(len(cs),5); self.assertIn('m7',{n for c in cs for n in c['defines']})
    def test_needed_code_comes_first_and_kinds_are_right(self):
        self.game(); cs=self.cards(); order=[c['file'] for c in cs]; kind={c['file']:c['kind'] for c in cs}
        self.assertLess(order.index('z_math.c'),order.index('a_main.c')); self.assertLess(order.index('a_main.c'),order.index('draw.c'))
        self.assertEqual(kind,{'a_main.c':'logic','z_math.c':'logic','draw.c':'platform','table.c':'data'})
    def test_tables_in_headers_are_data_not_types(self):
        self.put('moves.h','const struct Move gMoves[] =\n{\n'+''.join(f'    [MOVE_{i}] =\n    {{\n        .power = {i},\n    }},\n' for i in range(3000))+'};\n'); self.put('defs.h','struct Move { int power; };\n#define MAX 4\nint get_power(int id);\n')
        k={c['file']:c for c in self.cards()}; self.assertEqual((k['moves.h']['kind'],k['defs.h']['kind']),('data','types'))
        s.split(self.r,self.w); self.assertLess(len(s.show(self.w,k['moves.h']['id'])),1800)
    def test_headers_do_not_wait_for_code(self):
        self.put('u.h','#define TWICE(x) helper_fn(x)\n'); self.put('u.c','int helper_fn(int x)\n{\n    return TWICE(x);\n}\n')
        k={c['file']:c for c in self.cards()}; self.assertEqual(k['u.h']['needs'],[]); self.assertEqual(k['u.c']['needs'],[k['u.h']['id']])
    def test_c_projects_skip_headers_and_start_with_the_program(self):
        def card(i,file,kind): return {'id':i,'file':file,'kind':kind,'language':'c' if file.endswith('.c') else '','recovered':False,'needs':['h'] if i!='h' else [],'group':i,'defines':[],'tokens':1}
        cs=[card('h','include/a.h','types'),card('t','tools/fix.c','logic'),card('m','make.py','logic'),card('g','src/game.c','logic')]
        self.assertEqual(s.pick({'cards':cs},{})['id'],'g')
        self.assertEqual(s.pick({'cards':cs[:1]+[card('p','a.py','logic')]},{})['id'],'h')  # no C code: types are real work
    def test_smallest_category_first_and_all_of_it(self):
        def card(i,file): return {'id':i,'file':file,'kind':'logic','language':'c','recovered':False,'needs':[],'group':i,'defines':[],'tokens':1}
        cs=[card(f'src-battle-{n}-c-001','src/battle_x.c') for n in range(9)]+[card('src-tv-c-001','src/tv.c'),card('src-tv-c-002','src/tv.c')]+[card('src-item-c-001'+x,'src/item.c') for x in 'abcde']+[card('h','include/a.h')|{'kind':'types'}]
        data,st,order={'cards':cs},{},[]
        while c:=s.pick(data,st): order.append(s._area(c)); st[c['id']]={'state':'blocked','reason':'x'} if len(order)==1 else {'state':'done'}
        self.assertEqual(order,['Item']*5+['Tv']*2+['Battle']*9)  # Item is one card in five pieces
        self.assertEqual([c.split('-')[1] for c in self.choose(batch,data)],['item']*5+['tv']*2+['battle']*5)  # a round takes all of the smallest first, and fills up from the next ones
    def choose(self,batch,data):
        with mock.patch.object(s,'_from_c',return_value=True), mock.patch.object(batch.rom_calls,'from_rom',return_value=False): return batch.choose(data,{},'',12)
    def test_circular_calls_do_not_stall(self):
        self.put('p.c','int pong(int);\nint ping(int a)\n{\n    return pong(a);\n}\n'); self.put('q.c','int pong(int a)\n{\n    return ping(a);\n}\n')
        s.split(self.r,self.w); data,_=s._load(self.w); st={}
        for _ in data['cards']: st[s.pick(data,st)['id']]={'state':'done'}
        self.assertIsNone(s.pick(data,st))
    def test_ring_starts_where_least_is_missing(self):
        self.put('a.c','int fa(int x)\n{\n    return fb(x) + fc(x);\n}\n'); self.put('b.c','int fb(int x)\n{\n    return fa(x) + fc(x);\n}\n'); self.put('c.c','int fc(int x)\n{\n    return fa(x);\n}\n')
        s.split(self.r,self.w); self.assertEqual(s.pick(*s._load(self.w))['file'],'c.c'); self.assertIn('fake',s.show(self.w))
    def test_oversize_function_gets_reading_windows(self):
        self.put('h.c','int huge(int a)\n{\n'+'    a += 1;\n'*2000+'    return a;\n}\n')
        c=max(self.cards(500),key=lambda c:c['tokens']); self.assertGreater(len(c['read']),5); self.assertEqual((c['read'][0][0],c['read'][-1][1]),tuple(c['lines']))
    def test_done_needs_a_real_passing_check(self):
        self.game(); s.split(self.r,self.w); cid=s.pick(*s._load(self.w))['id']
        for bad in (['echo','ok'],['python','-c','pass'],['cargo','build']):
            with self.assertRaises(ValueError): s.finish(self.w,cid,bad)
        crate=Path(self.t.name)/'crate'; (crate/'src').mkdir(parents=True); (crate/'Cargo.toml').write_text('[package]\nname="c"\nversion="0.1.0"\nedition="2021"\n')
        lib=crate/'src/lib.rs'
        p=self.w/'.rom2rust/cards.json'; d=json.loads(p.read_text()); d['original']={cid:'failed'}; p.write_text(json.dumps(d))
        for body,ok in (('',False),('#[test] fn t(){assert_eq!(1,2)}',False),('#[test] fn t(){assert_eq!(2,2)}',True)):
            lib.write_text(body)
            if ok: self.assertIn('NOT DONE',s.finish(self.w,cid,['cargo','test','--offline'],crate))
            else:
                with self.assertRaises(RuntimeError): s.finish(self.w,cid,['cargo','test','--offline'],crate)
            self.assertEqual(cid in s._load(self.w)[1],ok)
    def test_resplit_keeps_finished_work_and_spots_changes(self):
        self.game(); s.split(self.r,self.w); d,_=s._load(self.w); m=next(c['id'] for c in d['cards'] if c['file']=='z_math.c')
        s._save(self.w,{m:{'state':'done','proven':True}}); self.put('a_main.c','int run_game(int x)\n{\n    return clamp_it(x) + 2;\n}\n')
        self.assertIn('STOP',s.show(self.w,next(c['id'] for c in d['cards'] if c['file']=='a_main.c')))
        s.split(self.r,self.w); self.assertEqual(s._load(self.w)[1],{m:{'state':'done','proven':True}})
        self.put('z_math.c','int clamp_it(int v)\n{\n    return v;\n}\n'); s.split(self.r,self.w); self.assertEqual(s._load(self.w)[1],{})
    def test_a_repair_on_the_same_lines_opens_only_its_card(self):
        self.game(); s.split(self.r,self.w); d,_=s._load(self.w); ids={c['file']:c['id'] for c in d['cards']}
        s._save(self.w,{i:{'state':'done'} for i in ids.values()}); self.assertIn('No card',s.changed(self.w))
        self.put('z_math.c','int clamp_it(int v)\n{\n    if (v > 8) { return 8; }\n    return v;\n}\n'); self.assertIn(ids['z_math.c'],s.changed(self.w))
        self.assertEqual(set(ids.values())-set(s._load(self.w)[1]),{ids['z_math.c']}); self.assertIn('No card',s.changed(self.w))
        self.put('a_main.c','\nint run_game(int x)\n{\n    return clamp_it(x) + 1;\n}\n\n\n'); self.assertIn('Left alone',s.changed(self.w)); self.assertIn(ids['a_main.c'],s._load(self.w)[1])
    def test_a_new_rule_opens_the_cards_it_changes(self):
        self.put('a.c','int slot[8];\nvoid Write(int x)\n{\n    slot[2] = x;\n}\n'); self.put('b.c','extern int slot[8];\nint Read(void)\n{\n    return slot[2];\n}\n'); self.put('c.c','int Other(int a)\n{\n    return a;\n}\n')
        s.split(self.r,self.w); d,_=s._load(self.w); ids={c['file']:c['id'] for c in d['cards']}; script=Path(self.t.name)/'prepare.py'
        copy='import sys\nt=open(sys.argv[1]).read()\n%sopen(sys.argv[2],"w").write(t)\n'; script.write_text(copy%'')
        p=self.w/'.rom2rust/cards.json'; d['prepare']=str(script); p.write_text(json.dumps(d)); s._save(self.w,{i:{'state':'done'} for i in ids.values()})
        self.assertEqual(s.new_rules(self.w),''); self.assertEqual(s.new_rules(self.w),'')
        script.write_text(copy%'# only a remark\n'); self.assertEqual(s.new_rules(self.w),'')
        script.write_text(copy%'t=t.replace("slot[2]","slot[5]")\n'); said=s.new_rules(self.w); self.assertIn('2 finished',said)
        self.assertEqual(set(s._load(self.w)[1]),{ids['c.c']}); self.assertEqual(s.new_rules(self.w),'')
        script.write_text('raise SystemExit(1)'); self.assertIn('no longer works for a.c, b.c, c.c',s.new_rules(self.w)); self.assertEqual(set(s._load(self.w)[1]),{ids['c.c']})
    def test_the_same_reasons_are_shown_together(self):
        self.game(); s.split(self.r,self.w); d,_=s._load(self.w); ids=[c['id'] for c in d['cards']]
        s._save(self.w,{i:{'state':'blocked','reason':'no way in'} for i in ids[:3]}); self.assertRegex(s.aside(self.w),r'^ +3  no way in\n')
    def test_a_run_uses_its_own_copy_of_the_pipeline(self):
        from pipeline import common
        with common.frozen() as here: self.assertEqual((here/'pipeline/cards.py').read_bytes(),(common.ROOT/'pipeline/cards.py').read_bytes()); self.assertFalse(here.is_relative_to(common.ROOT))
        self.assertFalse(here.exists())
    def test_never_writes_into_the_source(self):
        self.game()
        with self.assertRaises(ValueError): s.split(self.r,self.r/'work')
    def test_encrypted_program_is_refused(self):
        p=self.r/'EBOOT.BIN'; p.write_bytes(b'~PSP'+b'\0'*100)
        with self.assertRaisesRegex(ValueError,'encrypted'): s.split(p,self.w)
    def test_undefined_constants_are_named_and_enums_resolve(self):
        self.put('e.h','enum __attribute__((packed)) Zone\n{\n    ZONE_ONE,\n    ZONE_TWO = 5,\n};\n'); self.put('u.c','int zone(int x)\n{\n    return x == ZONE_TWO || x == MAP_SECRET;\n}\n')
        k={c['file']:c for c in self.cards()}; self.assertEqual(k['u.c']['needs'],[k['e.h']['id']]); self.assertEqual(k['u.c']['missing'],['MAP_SECRET'])
        s.split(self.r,self.w); self.assertIn('Never invent',s.show(self.w,k['u.c']['id']))
    def test_invented_values_cannot_be_marked_done(self):
        self.put('u.c','int zone(int x)\n{\n    return x == MAP_SECRET && x < INT_MAX;\n}\n'); s.split(self.r,self.w); cid=s.pick(*s._load(self.w))['id']; port=Path(self.t.name)/'port'; port.mkdir()
        self.assertEqual(s._load(self.w)[0]['cards'][0]['missing'],['MAP_SECRET'])
        mine=port/'v.h'; mine.write_text('#define MAP_SECRET 7'); other=Path(self.t.name)/'gen.h'; other.write_text('nothing')
        for v in (None,mine,other):
            with self.assertRaisesRegex(ValueError,'Not done'): s.finish(self.w,cid,['cargo','test'],port,v)
    def test_work_folder_shows_only_the_start_note_and_the_map(self):
        self.game(); s.split(self.r,self.w); self.assertEqual([p.name for p in self.w.iterdir() if not p.name.startswith('.')],['PROGRESS.html','START-HERE.md']); self.assertIn('"status":{}',(self.w/'.rom2rust/progress.js').read_text('utf-8'))
    def test_original_is_compiled_and_compared(self):
        self.put('m.c','#include <string.h>\nint clamp_it(int v)\n{\n    __asm__("nop");\n    return v > 9 ? 9 : v;\n}\n'); s.split(self.r,self.w); cid='m-c-001'; port=Path(self.t.name)/'port'; (port/'src').mkdir(parents=True)
        (port/'Cargo.toml').write_text('[package]\nname="port"\nversion="0.1.0"\nedition="2021"\n'); lib=port/'src/lib.rs'; lib.write_text('pub fn clamp_it(v:i32)->i32{v.min(10)}\n#[test] fn mine(){assert_eq!(clamp_it(3),3)}')
        with self.assertRaisesRegex(ValueError,'not enough'): s.finish(self.w,cid,['cargo','test'],port)
        said=s.original(self.w,cid,port,[]); self.assertIn('contains assembly',said); self.assertIn('ready',said); t=port/'tests/original_m_c_001.rs'; self.assertIn('int clamp_it(int v);',t.read_text());template=t.read_text(); run=['cargo','test','--offline','--test','original_m_c_001']
        with self.assertRaisesRegex(ValueError,'compare with'): s.finish(self.w,cid,['cargo','test'],port)
        with self.assertRaisesRegex(ValueError,'does not declare'): s.finish(self.w,cid,run,port)
        head='//   int clamp_it(int v);\nmod o { extern "C" { pub fn clamp_it(v:i32)->i32; } }\n'
        t.write_text(head+'#[test] fn t(){assert_eq!(1,1)}')
        with self.assertRaisesRegex(ValueError,'never calls'): s.finish(self.w,cid,run,port)
        t.write_text(head+'#[test] fn t(){for v in -5..50{assert_eq!(unsafe{o::clamp_it(v)},port::clamp_it(v),"{v}")}}')
        with self.assertRaisesRegex(RuntimeError,'failed'): s.finish(self.w,cid,run,port)
        lib.write_text('pub fn clamp_it(v:i32)->i32{v.min(9)}'); self.assertIn('compared only by a test written by hand',s.finish(self.w,cid,run,port))
        filled=template.replace('extern "C" {\n}','extern "C" { fn clamp_it(v:i32)->i32; }').replace('panic!("this comparison is not written yet");','let v=rng.below(99) as i32; let mut a=buffer(&mut rng,4); let mut b=a.clone(); unsafe{*data(&mut a)=1;*data(&mut b)=1;} assert_eq!(a,b); assert_eq!(unsafe{clamp_it(v)},port::clamp_it(v));')
        t.write_text(filled); self.assertIn('NOT DONE',s.finish(self.w,cid,run,port))
    def test_first_error_is_shown(self):
        out='error[E0425]: cannot find value `x`\n --> t.rs:1\n'+'warning: noise\n'*200; self.assertIn('E0425',s._why(out)); self.assertIn('left: 1',s._why('noise\n'*300+"thread 't' panicked at t.rs:1:\n left: 1"))
    def test_original_that_does_not_compile_is_only_self_tested(self):
        self.put('m.c','#include "generated.h"\nint f(int v)\n{\n    return v;\n}\n'); s.split(self.r,self.w); port=Path(self.t.name)/'port'; (port/'src').mkdir(parents=True)
        (port/'Cargo.toml').write_text('[package]\nname="port"\nversion="0.1.0"\nedition="2021"\n'); (port/'src/lib.rs').write_text('#[test] fn t(){}')
        self.assertIn('generated.h',s.original(self.w,'m-c-001',port,[])); self.assertIn('NOT DONE',s.finish(self.w,'m-c-001',['cargo','test','--offline'],port))
    def test_progress_says_what_was_only_self_tested(self):
        self.game(); s.split(self.r,self.w); ids=[c['id'] for c in s._load(self.w)[0]['cards'] if c['kind']=='logic']
        s._save(self.w,{ids[0]:{'state':'done','proven':True},ids[1]:{'state':'done','proven':False}}); self.assertIn('1/2 done (matches the original), 1 not fully compared',s.progress(self.w))
    def test_the_map_names_the_program(self):
        for root, source, name in (("w/cards/recovered", "w/rom/Some Game II.gba", "Some Game II"), ("w/Game-Rust/source", "w/Game-Rust/source", "Game-Rust"), ("w/tool", "w/tool", "tool"), ("w/v1.2", "w/v1.2", "v1.2")):
            self.assertEqual(s._title({"root": root, "source": source}), name)

    def test_report_and_map_come_from_the_log(self):
        self.game(); s.split(self.r,self.w); a,b=[c['id'] for c in s._load(self.w)[0]['cards'] if c['kind']=='logic'][:2]
        done={'state':'done','proven':True}; s._note(self.w,a,done,{}); s._save(self.w,{a:done}); s.block(self.w,b,'no "way" </script>')
        self.assertTrue(s._note(self.w,a,done,done)); said=s.report(self.w)
        self.assertIn(f'New cards done: 1\n  {a}\nBlocked: 1\n  {b}: no',said)
        with self.assertRaisesRegex(ValueError,'done already'): s.block(self.w,a,'x')
        js=(self.w/'.rom2rust/progress.js').read_text('utf-8'); self.assertNotIn('</',js); d=json.loads(js[5:-2])
        self.assertEqual((d['status'][a]['s'],d['status'][b]['s'],len(d['log'])),('done','blocked',2)); self.assertEqual(len(d['cards']),len(s._load(self.w)[0]['cards']))
        s.Now.begin(self.w,[a,b]); s.Now.at("Comparing every function"); now=json.loads((self.w/'.rom2rust/now.js').read_text('utf-8')[4:-2]); self.assertEqual((now['cards'],now['percent']),([a,b],60)); s.Now.end(); self.assertIn('"cards": []',(self.w/'.rom2rust/now.js').read_text('utf-8'))
        s.work([str(self.w),'map']); self.assertTrue((self.w/'PROGRESS.html').is_file())
        old=json.loads((self.w/'.rom2rust/log.jsonl').read_text().splitlines()[0]); old['at']='2020-01-01T00:00:00+00:00'; (self.w/'.rom2rust/log.jsonl').write_text(json.dumps(old)+'\n'+json.dumps({**old,'at':'2020-01-02T00:00:00+00:00','again':True})+'\n')
        self.assertIn('New cards done: 0',s.report(self.w)); self.assertIn('already done before: 1',s.report(self.w))
    def test_next_card_text_is_small(self):
        self.game(); s.split(self.r,self.w); self.assertLess(len(s.show(self.w)),1800)

def iso(system,files):
    """A tiny ISO 9660 image: root folder at sector 20, files after it."""
    img=bytearray(2048*40); lba=21
    def rec(name,l,n,flag=0):
        r=bytearray(33+len(name)+(1-len(name)%2)); r[0]=len(r); r[2:6]=struct.pack('<I',l); r[10:14]=struct.pack('<I',n); r[25]=flag; r[32]=len(name); r[33:33+len(name)]=name; return bytes(r)
    d=rec(b'\0',20,2048,2)+rec(b'\1',20,2048,2)
    for n,b in files.items(): img[lba*2048:lba*2048+len(b)]=b; d+=rec(n.encode()+b';1',lba,len(b)); lba+=1
    v=16*2048; img[v:v+6]=b'\1CD001'; img[v+8:v+40]=system.ljust(32).encode(); img[v+156:v+190]=rec(b'\0',20,2048,2); img[20*2048:20*2048+len(d)]=d
    return bytes(img)
class Discs(unittest.TestCase):
    def detect(self,data):
        with tempfile.TemporaryDirectory() as t: p=Path(t)/'g.iso'; p.write_bytes(data); return ia.detect_platform(p)
    def test_psp(self):
        pid,f=self.detect(iso('PSP GAME',{'EBOOT.BIN':b'~PSP1','BOOT.BIN':b'\x7fELF1','A.PRX':b'\x7fELF1','B.PRX':b'~SCE1'}))
        self.assertEqual((pid,f['main_program'],f['readable_modules'],f['encrypted_modules']),('psp',{'EBOOT.BIN':'encrypted','BOOT.BIN':'readable'},1,1)); self.assertNotIn('BLOCKED',f['note'])
    def test_psp_blocked(self): self.assertIn('BLOCKED',self.detect(iso('PSP GAME',{'EBOOT.BIN':b'~PSP1','BOOT.BIN':b'\0'*9}))[1]['note'])
    def test_playstation(self):
        self.assertEqual(self.detect(iso('PLAYSTATION',{'SYSTEM.CNF':b'BOOT2 = cdrom0:\\S;1'}))[0],'ps2'); self.assertEqual(self.detect(iso('PLAYSTATION',{'SYSTEM.CNF':b'BOOT = cdrom:\\S;1'}))[0],'ps1')
    def bare(self,name,data):
        with tempfile.TemporaryDirectory() as t: p=Path(t)/name; p.write_bytes(data); return ia.detect_platform(p),ia.encrypted_program(p)
    def test_bare_console_programs(self):
        e=lambda end,m,fl=0,abi=0: b'\x7fELF\1'+(b'\1' if end=='<' else b'\2')+b'\1'+bytes([abi])+b'\0'*8+struct.pack(end+'HHIIIII',2,m,1,0,0,0,fl)+b'\0'*60
        for name,data,want in (('a',e('<',8,0x10A23001),'psp'),('a',e('<',8,0x20924001),'ps2'),('a',e('>',0x15,0,0x66),'ps3'),('a',e('<',8,0x1000),'elf'),('a.dol',b'\0'*300,'gamecube'),('a',b'PS-X EXE'+b'\0'*99,'ps1')): self.assertEqual(self.bare(name,data)[0][0],want)
    def test_encrypted_console_programs_are_blocked(self):
        xex=lambda enc: b'XEX2'+b'\0'*16+struct.pack('>I',1)+struct.pack('>II',0x3FF,0x40)+b'\0'*0x20+struct.pack('>IHH',8,enc,1)+b'\0'*64
        for data,pid in ((b'SCE\0'+b'\0'*99,'ps3'),(b'\x7fPKG'+b'\0'*99,'ps3'),(xex(1),'xbox')):
            (p,f),why=self.bare('a.bin',data); self.assertEqual(p,pid); self.assertIn('BLOCKED',f['note']); self.assertIn('encrypted',why)
        (p,_),why=self.bare('a.xex',xex(0)); self.assertEqual((p,why),('xbox',None))
    def test_xbox_disc(self): self.assertEqual(self.detect(b'\0'*0x10000+b'MICROSOFT*XBOX*MEDIA'+b'\0'*3000)[0],'xbox')
    def test_other(self): self.assertEqual(self.detect(iso('LINUX',{'A.TXT':b'x'}))[0],'generic')
class Controller(unittest.TestCase):
    def test_install_keeps_existing_files(self):
        from pipeline import controller as k
        with tempfile.TemporaryDirectory() as t:
            t=Path(t)
            with self.assertRaises(ValueError): k.install(t)
            (t/'src').mkdir(); (t/'Cargo.toml').write_text(''); (t/'src/gamepad.rs').write_text('mine')
            self.assertIn('Kept your own version: src/gamepad.rs',k.install(t)); self.assertEqual((t/'src/gamepad.rs').read_text(),'mine'); self.assertTrue((t/'src/gamepad_android.rs').is_file())
if __name__=='__main__': unittest.main()
