// 1. Finds ARM and Thumb functions that are only reached through a pointer, now that it is known what is code and what is a constant.
// 2. ARM code keeps constants between functions. When the program runs from RAM, Ghidra thinks that they may change.
//    This marks each one that an instruction loads directly as constant, so the pseudo-C shows its value.
// 3. In long functions the compiler jumps with a call instruction (BL), because it reaches further. Ghidra then cuts the function in two there: this joins it again.
// 4. Small functions that only jump to the address in a register (_call_via_r3) are shown where they are used, as the call that they make.
// 5. Small functions that only call the console's BIOS get the arguments that the BIOS function takes.
// 6. Functions that were named after a case of a switch get a name of their own.
// 7. Jumps through a table that Ghidra gave up on, because a long jump (3) stands in front of it, are followed.
//@category Rom-2-Rust
import ghidra.app.cmd.disassemble.ArmDisassembleCommand;
import ghidra.app.cmd.function.CreateFunctionCmd;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.data.*;
import ghidra.program.model.listing.*;
import ghidra.program.model.mem.MemoryBlock;
import ghidra.program.model.symbol.*;

public class FinishRom extends GhidraScript {
    private static final String CONSTANTS = "ARM Constant Reference Analyzer";

    /** Ghidra's search for constants, for programs where its own does not end: in Pokemon Y it still repeated calls of the same length after an hour. It follows every function from its start,
     *  and then all code that is left. It takes nothing off that list when such code is in a function that never gets there from its start. Here every step takes something off.
     *  Whether that was the reason in Pokemon Y is not known: started from here, after the rest of the analysis, the search met no such place and took two minutes. */
    private static class Constants extends ghidra.app.plugin.core.analysis.ArmAnalyzer {
        final java.util.List<Address> stuck = new java.util.ArrayList<>();

        Constants(Program program) {
            canAnalyze(program);
            optionsChanged(program.getOptions(Program.ANALYSIS_PROPERTIES).getOptions(CONSTANTS), program);
        }

        @Override
        public void analyzeSet(Program program, ghidra.program.model.address.AddressSet left, ghidra.util.task.TaskMonitor monitor) throws ghidra.util.exception.CancelledException {
            while (!left.isEmpty()) {
                monitor.checkCancelled();
                Address first = left.getMinAddress();
                Instruction i = program.getListing().getInstructionAt(first);
                if (i == null) i = program.getListing().getInstructionAfter(first);
                if (i == null) return;
                Address start = i.getMinAddress();
                if (left.contains(start)) {
                    var done = analyzeLocation(program, start, left, monitor);
                    if (done != null && !done.isEmpty() && !done.contains(start)) {
                        stuck.add(start);
                        var values = new ghidra.program.util.SymbolicPropogator(program, false);
                        values.setParamRefCheck(checkParamRefsOption);
                        values.setParamPointerRefCheck(checkPointerParamRefsOption);
                        values.setReturnRefCheck(checkParamRefsOption);
                        values.setStoredRefCheck(checkStoredRefsOption);
                        left.delete(done);
                        done = flowConstants(program, start, new ghidra.program.model.address.AddressSet(left), values, monitor);
                    }
                    if (done != null) left.delete(done);
                }
                if (!left.isEmpty() && left.getMinAddress().compareTo(start) <= 0) left.deleteFromMin(start); // always further than before
            }
        }
    }

    private boolean searchesConstants() {
        return "false".equals(getCurrentAnalysisOptionsAndValues(currentProgram).get(CONSTANTS));
    }

    private final ghidra.program.model.address.AddressSet searched = new ghidra.program.model.address.AddressSet();

    /** Lets Ghidra look at what has changed, and searches new code for constants when Ghidra was told to leave that to this script. */
    private void settle() throws Exception {
        analyzeChanges(currentProgram);
        if (!searchesConstants()) return;
        long t = System.currentTimeMillis();
        var fresh = new ghidra.program.model.address.AddressSet();
        for (Instruction i : currentProgram.getListing().getInstructions(true)) if (!searched.contains(i.getMinAddress())) fresh.add(i.getMinAddress(), i.getMaxAddress());
        if (fresh.isEmpty()) return;
        searched.add(fresh);
        Constants search = new Constants(currentProgram);
        search.added(currentProgram, fresh, monitor, new ghidra.app.util.importer.MessageLog());
        analyzeChanges(currentProgram);
        println("SEARCHED " + fresh.getNumAddresses() + " bytes of code for constants, " + search.stuck.size() + " places that their function does not reach " + search.stuck.subList(0, Math.min(8, search.stuck.size())));
        logTime("constants", t);
    }

    /** Code that is in no function yet, or untouched bytes, directly after a function or after one of its constants.
     *  `loaded`: an instruction loads this address as a constant. Then it counts wherever it is: the code before it may be unused, and nobody knows of that. */
    private boolean mayStart(Address at, boolean loaded) {
        Listing listing = currentProgram.getListing();
        if (getFunctionContaining(at) != null || listing.getDefinedDataContaining(at) != null) return false;
        if (listing.getInstructionContaining(at) != null && listing.getInstructionAt(at) == null) return false; // inside an instruction
        if (loaded) return true;
        CodeUnit before = listing.getDefinedCodeUnitBefore(at);
        if (before == null || !before.getAddress().hasSameAddressSpace(at) || at.subtract(before.getMaxAddress()) > 4) return false;
        if (before instanceof Instruction && at.subtract(before.getMaxAddress()) == 3) { // two bytes in between that are no filler are its real first instruction, such as `push {r4}`
            try {
                short gap = getShort(at.subtract(2));
                if (gap != 0 && gap != 0x46c0) return false;
            } catch (ghidra.program.model.mem.MemoryAccessException e) {
                return false;
            }
        }
        if (before instanceof Instruction) return !((Instruction) before).hasFallthrough();
        return currentProgram.getReferenceManager().hasReferencesTo(before.getAddress());
    }

    /** All target addresses that at least one instruction reads from. One linear pass avoids millions of getReferencesTo() DB lookups. */
    private java.util.HashSet<Address> loadedAddresses() {
        java.util.HashSet<Address> read = new java.util.HashSet<>();
        for (Instruction i : currentProgram.getListing().getInstructions(true)) {
            if (monitor.isCancelled()) break;
            for (Reference r : i.getReferencesFrom()) {
                if (r.getReferenceType().isRead()) read.add(r.getToAddress());
            }
        }
        return read;
    }

    /** Thumb code calls ARM routines in RAM via `mov r12, pc; bx rN`. Ghidra treats `bx rN` as a tail jump and truncates the function. */
    private int fixIpCalls() throws Exception {
        java.util.HashSet<Address> owners = new java.util.HashSet<>();
        int fixed = 0;
        for (Instruction i : currentProgram.getListing().getInstructions(true)) {
            if (i.getLength() != 2 || (i.getShort(0) & 0xffff) != 0x46fc) continue;
            Address bxAt = i.getAddress().add(2);
            Instruction bx = getInstructionAt(bxAt);
            if (bx == null || bx.getLength() != 2 || (bx.getShort(0) & 0xff87) != 0x4700) continue;
            if (bx.getFlowOverride() == FlowOverride.CALL) continue;
            bx.setFlowOverride(FlowOverride.CALL);
            Address next = bxAt.add(2);
            if (getInstructionAt(next) == null) new ArmDisassembleCommand(next, null, true).applyTo(currentProgram, monitor);
            Function f = getFunctionContaining(bxAt);
            if (f != null) owners.add(f.getEntryPoint());
            fixed++;
        }
        for (Address a : owners) if (getFunctionAt(a) != null) CreateFunctionCmd.fixupFunctionBody(currentProgram, getFunctionAt(a), monitor);
        return fixed;
    }

    /** Disable analyzers that do not apply to raw ARM cartridge ROMs and cause repeated re-analysis stalls (e.g. Demangler GNU). */
    private void disableNoiseAnalyzers() {
        var opts = getCurrentAnalysisOptionsAndValues(currentProgram);
        for (String name : new String[] { "Demangler GNU", "Demangler Microsoft", "Embedded Media", "Apply Data Archives", "ASCII Strings", "Decompiler Parameter ID" }) {
            if (opts.containsKey(name)) setAnalysisOption(currentProgram, name, "false");
        }
    }

    private void logTime(String stage, long startMs) {
        println("TIME " + stage + " " + (System.currentTimeMillis() - startMs) + " ms");
    }

    private int pointedFunctions() throws Exception {
        java.util.TreeMap<Address, Boolean> targets = new java.util.TreeMap<>(); // address, and whether it is Thumb code
        java.util.HashSet<Address> loaded = new java.util.HashSet<>();
        java.util.HashSet<Address> readTargets = loadedAddresses();
        java.util.ArrayList<MemoryBlock> execBlocks = new java.util.ArrayList<>();
        java.util.HashMap<MemoryBlock, byte[]> execBytes = new java.util.HashMap<>();
        for (MemoryBlock block : currentProgram.getMemory().getBlocks()) {
            if (block.isInitialized() && block.isExecute()) {
                execBlocks.add(block);
                execBytes.put(block, new byte[(int) block.getSize()]);
                block.getBytes(block.getStart(), execBytes.get(block));
            }
        }
        for (MemoryBlock from : currentProgram.getMemory().getBlocks()) {
            if (!from.isInitialized() || execBlocks.isEmpty()) continue;
            byte[] b = execBytes.containsKey(from) ? execBytes.get(from) : new byte[(int) from.getSize()];
            if (!execBytes.containsKey(from)) from.getBytes(from.getStart(), b);
            for (int i = 0; i + 3 < b.length; i += 4) {
                boolean thumb = (b[i] & 1) != 0;
                if (!thumb && (b[i] & 3) != 0) continue;
                long to = (b[i] & 0xfeL) | (b[i + 1] & 0xffL) << 8 | (b[i + 2] & 0xffL) << 16 | (b[i + 3] & 0xffL) << 24;
                for (MemoryBlock block : execBlocks) {
                    long start = block.getStart().getOffset();
                    long size = block.getSize();
                    if (to < start || to >= start + size) continue;
                    int off = (int) (to - start);
                    byte[] tb = execBytes.get(block);
                    if (off + 4 > tb.length) continue;
                    // An even pointer may as well point to data. ARM functions practically always begin with an unconditional instruction.
                    if (!thumb && (tb[off + 3] & 0xf0) != 0xe0) continue;
                    Address addr = block.getStart().getNewAddress(to);
                    boolean isLoad = thumb && readTargets.contains(from.getStart().add(i));
                    // In a large ROM block, an un-loaded 4-byte pattern is often data (graphics/tables), not a function pointer.
                    if (!isLoad && !loaded.contains(addr) && size >= 0x40000L) {
                        if (thumb && (tb[off + 1] & 0xff) != 0xb5) continue;
                        if (!thumb && ((tb[off + 3] & 0xff) != 0xe9 || (tb[off + 2] & 0xff) != 0x2d || (tb[off + 1] & 0x40) != 0x40)) continue;
                    }
                    if (getFunctionAt(addr) != null) continue;
                    targets.put(addr, thumb);
                    if (isLoad) loaded.add(addr);
                }
            }
        }
        // An address that is counted from the instruction itself stands nowhere as a number: ldr r3,[constant]; add r3,pc.
        for (Instruction i : currentProgram.getListing().getInstructions(true)) {
            if (i.getLength() != 2 || (i.getShort(0) & 0xff78) != 0x4478) continue;
            int register = i.getShort(0) & 7;
            Instruction load = i.getPrevious();
            for (int n = 0; n < 8 && load != null && !(load.getLength() == 2 && (load.getShort(0) & 0xff00) == (0x4800 | register << 8)); n++) load = load.getPrevious();
            if (load == null || load.getLength() != 2 || (load.getShort(0) & 0xff00) != (0x4800 | register << 8)) continue;
            try {
                long constant = (load.getAddress().getOffset() + 4 & ~3L) + (load.getShort(0) & 0xff) * 4;
                long to = getInt(i.getAddress().getNewAddress(constant)) + i.getAddress().getOffset() + 4 & 0xffffffffL;
                MemoryBlock block = (to & 1) == 0 ? null : currentProgram.getMemory().getBlock(i.getAddress().getNewAddress(to));
                if (block != null && block.isInitialized() && block.isExecute()) {
                    Address target = i.getAddress().getNewAddress(to - 1);
                    targets.put(target, true);
                    loaded.add(target);
                }
            } catch (ghidra.program.model.mem.MemoryAccessException e) {
                continue;
            }
        }
        int made = 0;
        println("POINTED_CANDIDATES " + targets.size() + " loaded " + loaded.size() + " readRefs " + readTargets.size());
        for (boolean more = true; more && !monitor.isCancelled();) { // each one found can be the end that the next one follows
            more = false;
            for (var it = targets.entrySet().iterator(); it.hasNext() && !monitor.isCancelled();) {
                var next = it.next();
                Address at = next.getKey();
                boolean thumb = next.getValue(); // read before remove(), which may reuse the entry
                if (!mayStart(at, loaded.contains(at))) continue;
                it.remove();
                if (getInstructionAt(at) == null) new ArmDisassembleCommand(at, null, thumb).applyTo(currentProgram, monitor);
                if (getInstructionAt(at) != null && getFunctionAt(at) == null && createFunction(at, null) != null) {
                    made++;
                    more = true;
                }
            }
        }
        if (made > 0) markConstants();
        return made;
    }

    // Only the pipeline's validated linked destinations, never every branch.
    private int observedEntries() throws Exception {
        if (getScriptArgs().length == 0 || getScriptArgs()[0].equals("NONE")) return 0;
        int made=0;
        for (String row : java.nio.file.Files.readAllLines(java.nio.file.Path.of(getScriptArgs()[0]))) {
            monitor.checkCancelled();
            if (!row.matches("[0-9a-f]{8}")) continue;
            long key=Long.parseLong(row,16);
            boolean thumb=(key&1)!=0;
            boolean inRom = key >= 0x08000000L && key < 0x0a000000L;
            boolean inRam = key >= 0x02000000L && key < 0x04000000L;
            if ((!inRom && !inRam) || (!thumb && (key & 3) != 0)) continue;
            Address at=toAddr(key&~1L);
            MemoryBlock block=currentProgram.getMemory().getBlock(at);
            if (block==null || !block.isInitialized() || !block.isExecute() || !mayStart(at,true)) continue;
            if (getInstructionAt(at)==null) new ArmDisassembleCommand(at,null,thumb).applyTo(currentProgram,monitor);
            var mode=currentProgram.getProgramContext().getValue(currentProgram.getRegister("TMode"),at,false);
            if (getInstructionAt(at)!=null && (mode!=null && mode.signum()!=0)==thumb && createFunction(at,null)!=null) made++;
        }
        return made;
    }

    /** The code goes on, or jumps, to a place in the cartridge where there is no code: it is data that was read as instructions. */
    private boolean runsOut(Function f) {
        for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true)) {
            if (i.getFlowType().isCall()) continue; // the function may never come back
            Address next = i.getFallThrough();
            if (next != null && getInstructionAt(next) == null) return true;
            for (Address to : i.getFlows())
                if (to.getOffset() >= 0x08000000L && to.getOffset() < 0x0a000000L && getInstructionAt(to) == null) return true;
        }
        return false;
    }

    /** Thumb instructions that no program has: the second half of a `bl` without the first, or one that this processor does not know. */
    private boolean impossible(Function f) throws Exception {
        var tmode = currentProgram.getRegister("TMode");
        for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true)) {
            var mode = currentProgram.getProgramContext().getValue(tmode, i.getAddress(), false);
            if (mode == null || mode.signum() == 0 || i.getLength() != 2) continue;
            int op = i.getShort(0) & 0xffff;
            if ((op & 0xf800) == 0xe800 || (op & 0xf800) == 0xf800 && (op & 0x7ff) != 0) return true;
        }
        return runsOut(f);
    }

    // The low bit also occurs on pointers to odd byte offsets. Require two
    // independent literal loads followed by indexed byte reads, or a run of
    // repeated switch targets surrounding the speculative entry. Never
    // discard a linked, executed or explicitly named function.
    private int tableEntries() throws Exception {
        var observed = new java.util.HashSet<Long>();
        if (getScriptArgs().length > 0 && !getScriptArgs()[0].equals("NONE"))
            for (String row : java.nio.file.Files.readAllLines(java.nio.file.Path.of(getScriptArgs()[0])))
                if (row.matches("[0-9a-f]{8}")) observed.add(Long.parseLong(row,16)&~1L);
        if (getScriptArgs().length > 1 && !getScriptArgs()[1].equals("NONE"))
            for (String row : java.nio.file.Files.readAllLines(java.nio.file.Path.of(getScriptArgs()[1])))
                if (row.matches("[0-9a-f]{8}")) observed.add(Long.parseLong(row,16)&~1L);
        var readers = new java.util.HashMap<Long,java.util.Set<Long>>();
        var listing = currentProgram.getListing();
        for (Instruction ins : listing.getInstructions(true)) {
            if (ins.getLength()!=2 || (ins.getShort(0)&0xf800)!=0x4800) continue;
            int op = ins.getShort(0)&0xffff, base = (op>>8)&7;
            long literal = ((ins.getAddress().getOffset()+4)&~3L)+4*(op&255);
            MemoryBlock block = currentProgram.getMemory().getBlock(ins.getAddress());
            if (!block.contains(toAddr(literal+3)) || !block.contains(ins.getAddress().add(11))) continue;
            long ptr = Integer.toUnsignedLong(getInt(toAddr(literal)));
            if ((ptr&1)==0 || ptr<0x08000001L || ptr>=0x0a000000L) continue;
            for (int n=2;n<=8;n+=2) {
                Instruction add = getInstructionAt(ins.getAddress().add(n));
                if (add==null || add.getLength()!=2 || !add.hasFallthrough()) break;
                int a = add.getShort(0)&0xffff;
                if ((a&0xfe00)!=0x1800 || (((a>>3)&7)!=base && ((a>>6)&7)!=base)) {
                    if (add.getRegister(0)!=null && add.getRegister(0).equals(ins.getRegister(0))) break;
                    continue;
                }
                Instruction read = getInstructionAt(add.getAddress().add(2));
                if (read!=null && read.getLength()==2 && (read.getShort(0)&0xf800)==0x7800 &&
                        ((read.getShort(0)>>3)&7)==(a&7))
                    readers.computeIfAbsent(ptr-1,k->new java.util.HashSet<>()).add(literal);
                break;
            }
        }
        var tables = new java.util.ArrayList<Address>();
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            Address a = f.getEntryPoint();
            if (f.getTags().stream().anyMatch(t->t.getName().equals("rom2rust.table"))) f.removeTag("rom2rust.table");
            long pc = a.getOffset();
            if (pc<0x08000010L || pc>=0x0a000000L || observed.contains(pc) || !f.getName().startsWith("FUN_")) continue;
            // A Thumb/ARM entry instruction is at least 2 bytes. A 1-byte first range marks data decoded as code.
            var firstRange = f.getBody().getFirstRange();
            if (firstRange != null && firstRange.getLength() == 1) {
                tables.add(a);
                continue;
            }
            Instruction first = getInstructionAt(a);
            if (first==null) continue;
            boolean flow=false, constant=false;
            for (var ref:getReferencesTo(a)) {
                flow |= ref.getReferenceType().isFlow() && !f.getBody().contains(ref.getFromAddress());
                Instruction from = ref.getReferenceType().isRead() ? getInstructionAt(ref.getFromAddress()) : null;
                constant |= from!=null && from.getLength()==2 && (from.getShort(0)&0xf800)==0x4800;
            }
            if (flow) continue;
            if (constant && (pc&3)==0 && f.getBody().getNumAddresses()<=4 && runsOut(f) || (first.getShort(0)&0xff00)!=0xb500 && impossible(f)) {
                tables.add(a);
                continue;
            }
            if (first.getLength()!=2) continue;
            // A pointer low half may itself decode as push. Protect real
            // prologues from byte-read heuristics, but still test the full
            // run of aligned switch destinations around the candidate.
            boolean table=(first.getShort(0)&0xff00)!=0xb500 && readers.containsKey(pc) && readers.get(pc).size()>=2;
            MemoryBlock block=currentProgram.getMemory().getBlock(a);
            if ((pc&3)==0 && block.contains(a.subtract(12)) && block.contains(a.add(31))) {
                int dest=getInt(a);
                if ((dest&1)==0 && dest>pc+16 && dest<pc+4096 && block.contains(toAddr(dest))) {
                    boolean repeated=true, distinct=false;
                    for (int j=0;j<8;j++) repeated &= getInt(a.add(4*j))==dest;
                    for (int j=-3;j<0;j++) {
                        int prior=getInt(a.add(4*j));
                        distinct |= prior!=dest;
                        repeated &= (prior&1)==0 && prior>pc+16 && prior<pc+4096;
                    }
                    table |= repeated && distinct;
                }
            }
            if (table) tables.add(a);
        }
        // Keep the symbol during decompilation. Removing it changes unrelated
        // callers that use the address as data.
        for (Address a:tables) getFunctionAt(a).addTag("rom2rust.table");
        return tables.size();
    }

    /** Tags unobserved, uncalled ARM IRQ-mode return tails (handled at runtime by the console's ram_irq dispatcher). */
    private int irqTails() throws Exception {
        var observed = observedAddresses();
        ghidra.program.model.lang.Register tmode = currentProgram.getRegister("TMode");
        int tagged = 0;
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            if (f.getTags().stream().anyMatch(t -> t.getName().equals("rom2rust.irq_tail"))) f.removeTag("rom2rust.irq_tail");
            Address a = f.getEntryPoint();
            long pc = a.getOffset();
            if (!f.getName().startsWith("FUN_") || observed.contains(pc) || f.getBody().getNumAddresses() > 128) continue;
            var mode = tmode == null ? null : currentProgram.getProgramContext().getValue(tmode, a, false);
            if (mode != null && mode.signum() != 0) continue; // ARM only
            boolean called = false;
            for (Reference r : getReferencesTo(a)) called |= r.getReferenceType().isCall();
            if (called) continue;
            boolean hasMrs = false, hasIrqMode = false, hasMsrCpsr = false, hasMsrSpsr = false, hasBxLr = false;
            for (Instruction ins : currentProgram.getListing().getInstructions(f.getBody(), true)) {
                if (ins.getLength() != 4) continue;
                int op = ins.getInt(0);
                if ((op & 0x0fff_0fff) == 0x010f_0000) hasMrs = true;
                else if ((op & 0x0ff0_0fff) == 0x0380_0092) hasIrqMode = true;
                else if ((op & 0x0fff_fff0) == 0x0129_f000) hasMsrCpsr = true;
                else if ((op & 0x0fff_fff0) == 0x0169_f000) hasMsrSpsr = true;
                else if (op == 0xe12f_ff1e) hasBxLr = true;
            }
            if (hasMrs && hasIrqMode && hasMsrCpsr && hasMsrSpsr && hasBxLr) {
                f.addTag("rom2rust.irq_tail");
                tagged++;
            }
        }
        return tagged;
    }

    @Override
    public void run() throws Exception {
        if (!currentProgram.getLanguageID().getIdAsString().startsWith("ARM")) return;
        long t0 = System.currentTimeMillis();
        disableNoiseAnalyzers();
        if (searchesConstants()) settle();
        markConstants();
        logTime("markConstants", t0);
        long t = System.currentTimeMillis();
        int made = observedEntries();
        if (made > 0) settle();
        logTime("observedEntries", t);
        println("OBSERVED "+made+" additional linked destinations");
        t = System.currentTimeMillis();
        for (int round = 0, more; round < 3 && (more = pointedFunctions()) > 0; round++) { // only after the analysis is it known what the new code uses, and so where the next function can start
            made += more;
            settle();
        }
        logTime("pointedFunctions", t);
        t = System.currentTimeMillis();
        int veneers = thumbToArmVeneers();
        if (veneers > 0) settle();
        int armFixed = fixArmCollisions();
        if (armFixed > 0) settle();
        logTime("thumbToArmVeneers", t);
        println("VENEERS " + veneers + " Thumb-to-ARM targets recovered, ARM_COLLISIONS " + armFixed + " fixed");
        t = System.currentTimeMillis();
        int ipCalls = fixIpCalls();
        if (ipCalls > 0) settle();
        logTime("fixIpCalls", t);
        println("POINTED " + made + " more functions, IPCALLS " + ipCalls + " fixed, CONSTANTS " + markConstants() + ", ENDLESS " + withoutEnd() + " removed");
        println("PADDING " + withoutPadding() + " starts moved");
        t = System.currentTimeMillis();
        int joined = 0, tables = 0;
        for (int round = 0; round < 4 && !monitor.isCancelled(); round++) {
            joined += joinLongJumps();
            int more = followTables();
            tables += more;
            if (more == 0) break;
            settle(); // the new code calls functions that nobody saw before
            if (pointedFunctions() > 0) settle();
            withoutEnd();
            withoutPadding();
        }
        logTime("tablesAndJoins", t);
        println("TABLES " + tables + " more followed");
        println("JOINED " + joined + " functions, SEPARATED " + separateEntries() + ", SHOWN " + showRegisterCalls() + " calls through a register, " + describeBios() + " of the BIOS");
        println("BEHIND " + codeBehindJumps() + " long jumps there is code that belongs to them");
        println("BRIDGES " + bridgesForThumb() + " that ARM code enters");
        println("RENAMED " + namesOfTheirOwn() + " functions that were named after a case of a switch");
        println("TABLE DATA " + tableEntries() + " speculative Thumb entries identified");
        println("IRQ TAILS " + irqTails() + " internal ARM IRQ-return tails identified");
        logTime("total", t0);
    }

    /** Thumb-to-ARM trampoline `adr rN, #0; bx rN` at a word-aligned address switches to ARM at `at + 4`. */
    private int thumbToArmVeneers() throws Exception {
        java.util.LinkedHashSet<Address> targets = new java.util.LinkedHashSet<>();
        java.util.LinkedHashSet<Function> stale = new java.util.LinkedHashSet<>();
        ghidra.program.model.lang.Register tmode = currentProgram.getRegister("TMode");
        for (MemoryBlock block : currentProgram.getMemory().getBlocks()) {
            if (!block.isInitialized() || !block.isExecute()) continue;
            byte[] b = new byte[(int) block.getSize()];
            block.getBytes(block.getStart(), b);
            int startPad = (int) ((4 - (block.getStart().getOffset() & 3L)) & 3L);
            for (int off = startPad; off + 8 <= b.length; off += 4) {
                int h1 = (b[off] & 0xff) | ((b[off + 1] & 0xff) << 8);
                if ((h1 & 0xf8ff) != 0xa000) continue; // adr rN, #0
                int reg = (h1 >> 8) & 7;
                int h2 = (b[off + 2] & 0xff) | ((b[off + 3] & 0xff) << 8);
                if (h2 != (0x4700 | (reg << 3))) continue; // bx rN
                if ((b[off + 7] & 0xf0) != 0xe0) continue; // unconditional ARM instruction follows
                Address at = block.getStart().add(off);
                boolean prevArmRet = off >= 4 && b[off - 4] == 0x1e && (b[off - 3] & 0xff) == 0xff && b[off - 2] == 0x2f && (b[off - 1] & 0xff) == 0xe1;
                if (getFunctionAt(at) == null && getInstructionAt(at) == null && !prevArmRet) continue;
                Address arm = at.add(4);
                Function existing = getFunctionAt(arm);
                if (existing != null) {
                    var mode = tmode == null ? null : currentProgram.getProgramContext().getValue(tmode, arm, false);
                    if (mode == null || mode.signum() == 0) continue;
                    stale.add(existing);
                } else if (getFunctionContaining(arm) != null) {
                    continue;
                }
                targets.add(arm);
            }
        }
        for (Function existing : stale) {
            var body = existing.getBody();
            removeFunction(existing);
            currentProgram.getListing().clearCodeUnits(body.getMinAddress(), body.getMaxAddress(), false);
        }
        int made = 0;
        for (Address arm : targets) {
            if (getInstructionAt(arm) == null) new ArmDisassembleCommand(arm, null, false).applyTo(currentProgram, monitor);
            if (getInstructionAt(arm) != null && createFunction(arm, null) != null) made++;
        }
        return made;
    }

    /** Clears stale misaligned Thumb instructions colliding with fallthrough ARM code inside mixed Thumb/ARM functions. */
    private int fixArmCollisions() throws Exception {
        ghidra.program.model.lang.Register tmode = currentProgram.getRegister("TMode");
        if (tmode == null) return 0;
        int fixed = 0;
        java.util.LinkedHashSet<Address> owners = new java.util.LinkedHashSet<>();
        for (int round = 0; round < 6 && !monitor.isCancelled(); round++) {
            java.util.LinkedHashSet<Address> collide = new java.util.LinkedHashSet<>();
            for (Instruction ins : currentProgram.getListing().getInstructions(true)) {
                if (ins.getLength() != 4 || !ins.hasFallthrough()) continue;
                var m = currentProgram.getProgramContext().getValue(tmode, ins.getAddress(), false);
                if (m != null && m.signum() != 0) continue; // ARM only
                Address next = ins.getMaxAddress().next();
                if ((next.getOffset() & 3L) != 0L) continue;
                MemoryBlock block = currentProgram.getMemory().getBlock(next);
                if (block == null || !block.isExecute() || !block.contains(next.add(3))) continue;
                Instruction atNext = getInstructionAt(next);
                Instruction atMid = getInstructionAt(next.add(2));
                var mNext = atNext == null ? null : currentProgram.getProgramContext().getValue(tmode, next, false);
                var mMid = atMid == null ? null : currentProgram.getProgramContext().getValue(tmode, next.add(2), false);
                boolean thumbAtNext = atNext != null && mNext != null && mNext.signum() != 0;
                boolean thumbAtMid = atNext == null && atMid != null && mMid != null && mMid.signum() != 0;
                if (!thumbAtNext && !thumbAtMid) continue;
                Function fn = getFunctionContaining(ins.getAddress());
                Function existing = getFunctionAt(next);
                if (existing != null && !existing.equals(fn)) continue; // never overwrite another real function entry
                if ((getInt(next) >>> 28) != 0xe) continue; // require unconditional ARM encoding
                collide.add(next);
                if (fn != null) owners.add(fn.getEntryPoint());
            }
            if (collide.isEmpty()) break;
            for (Address next : collide) {
                currentProgram.getListing().clearCodeUnits(next, next.add(3), false);
                new ArmDisassembleCommand(next, null, false).applyTo(currentProgram, monitor);
                fixed++;
            }
        }
        for (Address entry : owners) {
            Function f = getFunctionAt(entry);
            if (f != null) CreateFunctionCmd.fixupFunctionBody(currentProgram, f, monitor);
        }
        return fixed;
    }

    /** 0x02004778 is `bx pc` for Thumb code, and does nothing that matters for ARM code. Some games enter it both ways. The function begins behind it. */
    private int bridgesForThumb() throws Exception {
        java.util.List<Address> found = new java.util.ArrayList<>();
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            Instruction i = getInstructionAt(f.getEntryPoint());
            if (i != null && !f.isThunk() && i.getLength() == 4 && i.getInt(0) == 0x02004778 && getInstructionAt(f.getEntryPoint().add(4)) != null) found.add(f.getEntryPoint());
        }
        for (Address at : found) {
            Address real = at.add(4);
            removeFunctionAt(at);
            Function f = getFunctionAt(real) != null ? getFunctionAt(real) : createFunction(real, null);
            if (f == null) { createFunction(at, null); continue; }
            Function bridge = currentProgram.getFunctionManager().createFunction(null, at, new ghidra.program.model.address.AddressSet(at, at.add(3)), SourceType.DEFAULT);
            if (bridge != null) bridge.setThunkedFunction(f);
        }
        return found.size();
    }

    /** A function where Ghidra also sees a case of a switch is called caseD_f, and so is one at every other switch with that case. Rust needs one name for one function. */
    private int namesOfTheirOwn() throws Exception {
        int changed = 0;
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            if (!f.getName().startsWith("caseD_") && !f.getName().startsWith("switchD")) continue;
            f.getSymbol().setNameAndNamespace("FUN_" + f.getEntryPoint().toString().replace("::", "__"), currentProgram.getGlobalNamespace(), SourceType.ANALYSIS);
            changed++;
        }
        return changed;
    }

    /** Data can look like the address of a function. Code that nothing calls, and that runs on and on without a return or a jump, is no function. */
    private int withoutEnd() throws Exception {
        java.util.List<Function> wrong = new java.util.ArrayList<>();
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            if (f.isThunk() || f.isInline() || f.getBody().getNumAddresses() < 2) continue;
            boolean ends = false;
            for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true)) ends |= !i.hasFallthrough() || i.getFlowType().isTerminal();
            for (var r : getReferencesTo(f.getEntryPoint())) ends |= r.getReferenceType().isFlow();
            if (!ends && getFunctionAt(f.getBody().getMaxAddress().next()) == null) wrong.add(f);
        }
        for (Function f : wrong) {
            var body = f.getBody();
            removeFunction(f);
            currentProgram.getListing().clearCodeUnits(body.getMinAddress(), body.getMaxAddress(), false);
        }
        return wrong.size();
    }

    /** Two empty bytes before a function are there to fill up to a multiple of 4. Ghidra can take them for its first instruction. */
    private int withoutPadding() throws Exception {
        java.util.List<Address> wrong = new java.util.ArrayList<>();
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            Address at = f.getEntryPoint();
            Instruction i = getInstructionAt(at);
            if (i == null || i.getLength() != 2 || at.getOffset() % 4 != 2 || i.getShort(0) != 0 && i.getShort(0) != 0x46c0) continue;
            boolean used = false;
            for (Reference r : getReferencesTo(at)) used |= r.getReferenceType().isFlow();
            if (!used && getInstructionAt(at.add(2)) != null) wrong.add(at);
        }
        for (Address at : wrong) {
            removeFunctionAt(at);
            currentProgram.getListing().clearCodeUnits(at, at.add(1), false);
            if (getFunctionAt(at.add(2)) == null) createFunction(at.add(2), null);
            else CreateFunctionCmd.fixupFunctionBody(currentProgram, getFunctionAt(at.add(2)), monitor);
        }
        return wrong.size();
    }

    /** Functions that only start one of the console's own (swi) take its arguments, which Ghidra does not know. */
    private int describeBios() throws Exception {
        int[] takes = { 0, 1, 0, 0, 2, 0, 2, 2, 1, 1, 2, 3, 3, 0, 3, 4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 1, 0, 0, 0, 0, 0, 3 };
        int done = 0;
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            Instruction i = getInstructionAt(f.getEntryPoint());
            if (i == null || i.getLength() != 2 || (i.getShort(0) & 0xff00) != 0xdf00) continue;
            int n = i.getShort(0) & 0xff;
            ParameterImpl[] p = new ParameterImpl[n < takes.length ? takes[n] : 0];
            for (int k = 0; k < p.length; k++) p[k] = new ParameterImpl("param_" + (k + 1), new Undefined4DataType(), currentProgram);
            boolean gives = (n >= 6 && n <= 10) || n == 31;
            f.updateFunction("__stdcall", new ReturnParameterImpl(gives ? new Undefined4DataType() : VoidDataType.dataType, currentProgram), Function.FunctionUpdateType.DYNAMIC_STORAGE_ALL_PARAMS, true, SourceType.USER_DEFINED, p);
            done++;
        }
        return done;
    }

    /** A jump through a table behind a long jump: only when Ghidra knows that the BL there is no call does it see how long the table is. */
    private int followTables() throws Exception {
        java.util.TreeMap<Address, java.util.List<Address>> open = new java.util.TreeMap<>();
        var observed = observedAddresses();
        int done = 0;
        java.util.ArrayList<Address> candidates = new java.util.ArrayList<>();
        for (Instruction i : currentProgram.getListing().getInstructions(true)) {
            if (i.getLength() == 2 && (i.getShort(0) & 0xff87) == 0x4687 && getFunctionContaining(i.getAddress()) != null) // mov pc,rN
                candidates.add(i.getAddress());
        }
        for (Address at : candidates) {
            Instruction i = getInstructionAt(at);
            Function f = i == null ? null : getFunctionContaining(at);
            if (f == null) continue;
            if (thumbJumpTable(f, i, observed)) { done++; continue; }
            if (!follows(i)) open.computeIfAbsent(f.getEntryPoint(), key -> new java.util.ArrayList<>()).add(at);
        }
        if (open.isEmpty()) return done;
        ghidra.app.decompiler.DecompInterface decompiler = new ghidra.app.decompiler.DecompInterface();
        try {
            if (!decompiler.openProgram(currentProgram)) return done;
            for (var e : open.entrySet()) {
                Function f = getFunctionAt(e.getKey());
                if (f == null || monitor.isCancelled()) continue;
                CreateFunctionCmd.fixupFunctionBody(currentProgram, f, monitor);
                var result = decompiler.decompileFunction(f, 30, monitor);
                if (result.getHighFunction() == null) continue;
                new ghidra.app.cmd.function.DecompilerSwitchAnalysisCmd(result).applyTo(currentProgram, monitor);
                for (Address at : e.getValue()) {
                    Instruction jump = getInstructionAt(at);
                    if (jump != null && follows(jump)) done++;
                }
            }
        } finally {
            decompiler.dispose();
        }
        return done;
    }

    private java.util.HashSet<Long> observedAddresses() throws Exception {
        var observed = new java.util.HashSet<Long>();
        if (getScriptArgs().length > 0 && !getScriptArgs()[0].equals("NONE"))
            for (String row : java.nio.file.Files.readAllLines(java.nio.file.Path.of(getScriptArgs()[0])))
                if (row.matches("[0-9a-f]{8}")) observed.add(Long.parseLong(row, 16) & ~1L);
        if (getScriptArgs().length > 1 && !getScriptArgs()[1].equals("NONE"))
            for (String row : java.nio.file.Files.readAllLines(java.nio.file.Path.of(getScriptArgs()[1])))
                if (row.matches("[0-9a-f]{8}")) observed.add(Long.parseLong(row, 16) & ~1L);
        return observed;
    }

    /** Recovers agbcc Thumb switch tables `cmp rIdx,#max; bls +2; bl def; lsl rD,rIdx,#2; ldr rT,[pc,#imm]; add rD,rD,rT; ldr rD,[rD]; mov pc,rD`. */
    private boolean thumbJumpTable(Function f, Instruction jump, java.util.Set<Long> observed) throws Exception {
        Address at = jump.getAddress();
        MemoryBlock block = currentProgram.getMemory().getBlock(at);
        if (block == null || !block.isExecute() || !block.contains(at.subtract(16))) return false;
        int opPc = jump.getShort(0) & 0xffff;
        if ((opPc & 0xff87) != 0x4687) return false;
        int rD = (opPc >> 3) & 7;
        int opLdrD = getShort(at.subtract(2)) & 0xffff;
        if (opLdrD != (0x6800 | (rD << 3) | rD)) return false;
        int opAdd = getShort(at.subtract(4)) & 0xffff;
        if ((opAdd & 0xfe00) != 0x1800 || (opAdd & 7) != rD) return false;
        int a1 = (opAdd >> 3) & 7, a2 = (opAdd >> 6) & 7;
        int rT = a1 == rD ? a2 : (a2 == rD ? a1 : -1);
        if (rT < 0) return false;
        int opLdrT = getShort(at.subtract(6)) & 0xffff;
        if ((opLdrT & 0xf800) != 0x4800 || ((opLdrT >> 8) & 7) != rT) return false;
        int opLsl = getShort(at.subtract(8)) & 0xffff;
        if ((opLsl & 0xffc0) != 0x0080 || (opLsl & 7) != rD) return false;
        int rIdx = (opLsl >> 3) & 7;
        int bl1 = getShort(at.subtract(12)) & 0xffff, bl2 = getShort(at.subtract(10)) & 0xffff;
        int bls = getShort(at.subtract(14)) & 0xffff, cmp = getShort(at.subtract(16)) & 0xffff;
        if ((bl1 & 0xf800) != 0xf000 || (bl2 & 0xf800) != 0xf800 || bls != 0xd901) return false;
        if ((cmp & 0xf800) != 0x2800 || ((cmp >> 8) & 7) != rIdx) return false;
        int count = (cmp & 0xff) + 1;
        long pool = ((at.subtract(6).getOffset() + 4) & ~3L) + 4L * (opLdrT & 0xff);
        if (!block.contains(toAddr(pool + 3))) return false;
        long table = Integer.toUnsignedLong(getInt(toAddr(pool)));
        if ((table & 3L) != 0L || !block.contains(toAddr(table)) || !block.contains(toAddr(table + 4L * count - 1))) return false;
        long minOk = f.getEntryPoint().getOffset(), maxOk = table + 0x10000L;
        java.util.LinkedHashSet<Address> targets = new java.util.LinkedHashSet<>();
        for (int i = 0; i < count; i++) {
            long dest = Integer.toUnsignedLong(getInt(toAddr(table + 4L * i)));
            if ((dest & 1L) != 0L || dest < minOk || dest >= maxOk || !block.contains(toAddr(dest))) return false;
            targets.add(toAddr(dest));
        }
        ghidra.program.model.lang.Register tmode = currentProgram.getRegister("TMode");
        java.util.HashSet<Address> existingRefs = new java.util.HashSet<>();
        for (Reference r : jump.getReferencesFrom())
            if (r.getReferenceType().isJump() && r.getReferenceType().isComputed()) existingRefs.add(r.getToAddress());
        boolean changed = false;
        Instruction defBl = getInstructionAt(at.subtract(12));
        if (defBl != null && defBl.getFlowType().isCall()) { defBl.setFlowOverride(FlowOverride.BRANCH); changed = true; }
        for (Address dest : targets) {
            Function existing = getFunctionAt(dest);
            if (existing != null && !existing.equals(f) && !observed.contains(dest.getOffset())) {
                boolean called = false;
                for (Reference r : getReferencesTo(dest)) called |= r.getReferenceType().isCall();
                if (!called) { removeFunction(existing); changed = true; }
            }
            Instruction ins = getInstructionAt(dest);
            var mode = tmode == null ? null : currentProgram.getProgramContext().getValue(tmode, dest, false);
            if (ins == null || (mode != null && mode.signum() == 0)) {
                Address end = dest.add(1);
                if (mode != null && mode.signum() == 0) {
                    Instruction cur = ins;
                    while (cur != null && cur.getAddress().subtract(dest) < 0x400) {
                        if (!cur.getAddress().equals(dest) && (getFunctionAt(cur.getAddress()) != null || !block.contains(cur.getMaxAddress()))) break;
                        var cm = currentProgram.getProgramContext().getValue(tmode, cur.getAddress(), false);
                        if (cm == null || cm.signum() != 0) break;
                        end = cur.getMaxAddress();
                        cur = cur.getNext();
                    }
                }
                currentProgram.getListing().clearCodeUnits(dest, end, false);
                new ArmDisassembleCommand(dest, null, true).applyTo(currentProgram, monitor);
                changed = true;
            }
            if (!existingRefs.contains(dest)) {
                currentProgram.getReferenceManager().addMemoryReference(at, dest, RefType.COMPUTED_JUMP, SourceType.ANALYSIS, 0);
                changed = true;
            }
        }
        if (changed) CreateFunctionCmd.fixupFunctionBody(currentProgram, f, monitor);
        return changed;
    }

    private boolean follows(Instruction i) {
        for (Reference r : i.getReferencesFrom()) if (r.getReferenceType().isJump() && r.getReferenceType().isComputed()) return true;
        return false;
    }

    /** What is called and goes back with `bx lr`, or only goes on to a fixed address, is a function. A long jump with BL has destroyed the way back. */
    private boolean comesBack(Function f) throws Exception {
        boolean called = false, back = false;
        for (Reference r : getReferencesTo(f.getEntryPoint())) called |= r.getReferenceType().isCall();
        if (!called) return false;
        // Wherever it goes, also into the end that it shares with another function.
        java.util.ArrayDeque<Address> todo = new java.util.ArrayDeque<>(java.util.List.of(f.getEntryPoint()));
        for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true)) todo.add(i.getAddress());
        java.util.HashSet<Address> seen = new java.util.HashSet<>();
        while (!todo.isEmpty()) {
            Address at = todo.remove();
            Instruction i = getInstructionAt(at);
            if (i == null || !seen.add(at)) continue;
            if (seen.size() > 4000) return false;
            String text = i.toString().toLowerCase();
            if (text.startsWith("pop") || text.contains("sp!") || i.getFlowType().isCall()) return false;
            back |= text.matches("bx\\s+lr");
            if (i.getFallThrough() != null) todo.add(i.getFallThrough());
            for (Address to : i.getFlows()) todo.add(to);
        }
        Instruction first = getInstructionAt(f.getEntryPoint()), second = first == null ? null : first.getNext();
        return back || second != null && first.getLength() == 2 && (first.getShort(0) & 0xf800) == 0x4800 && (second.getShort(0) & 0xffff) == (0x4700 | (first.getShort(0) >> 8 & 7) << 3);
    }

    /** A `bx r3` at the end of a function can also serve as the call through a register: who calls it goes on behind the call. */
    private boolean isCalled(Function f) {
        for (Reference r : getReferencesTo(f.getEntryPoint())) if (r.getReferenceType().isCall()) return true;
        return false;
    }

    /** Is this only the rest of another function? It gives back a stack that it never took, and one function alone "calls" it or also jumps there. */
    private Function restOf(Function f) throws Exception {
        if (isBridge(f) || f.isThunk() || comesBack(f) || isRegisterCall(f) && isCalled(f)) return null;
        Instruction before = getInstructionBefore(f.getEntryPoint());
        if (before != null && before.getMaxAddress().next().equals(f.getEntryPoint()) && before.hasFallthrough() && getFunctionContaining(before.getAddress()) != null
            && !isRegisterCall(getFunctionContaining(before.getAddress()))) {
            return getFunctionContaining(before.getAddress()); // in the middle of other code: nobody meant to call this
        }
        boolean gives = false;
        for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true)) {
            String name = i.getMnemonicString().toLowerCase();
            if (name.startsWith("push") || name.startsWith("stmdb") || i.toString().toLowerCase().matches("str\\s+lr,\\s*\\[sp.*")) return null;
            if (name.startsWith("pop") || name.startsWith("ldmia") && i.toString().contains("sp!")) gives = true;
        }
        Function owner = null;
        boolean jumps = false;
        for (Reference r : getReferencesTo(f.getEntryPoint())) {
            Function from = getFunctionContaining(r.getFromAddress());
            if (from == null || from.equals(f)) continue;
            if (isBridge(from) || from.isThunk()) return null;
            // From ARM to Thumb code: a function that only moves `this` and goes on in the real one.
            Instruction jump = getInstructionAt(r.getFromAddress()), first = getInstructionAt(f.getEntryPoint());
            if (jump != null && first != null && jump.getMnemonicString().equalsIgnoreCase("bx") && jump.getLength() == 4 && first.getLength() == 2) return null;
            if (r.getReferenceType().isJump()) jumps = true;
            else if (!r.getReferenceType().isCall() || getInstructionAt(r.getFromAddress()) == null) return null;
            if (owner == null || from.getEntryPoint().compareTo(owner.getEntryPoint()) < 0) owner = from;
        }
        for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true))
            if (i.getFlowType().isJump()) for (Address to : i.getFlows()) {
                Function other = getFunctionContaining(to);
                if (other != null && !other.equals(f) && !other.getEntryPoint().equals(to)) jumps = true;
            }
        return gives || jumps ? owner : null;
    }

    private int joinLongJumps() throws Exception {
        java.util.TreeMap<Address, Address> rest = new java.util.TreeMap<>();
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            Function owner = restOf(f);
            if (owner != null) rest.put(f.getEntryPoint(), owner.getEntryPoint());
        }
        java.util.TreeSet<Address> owners = new java.util.TreeSet<>();
        for (var e : rest.entrySet()) {
            Address owner = e.getValue();
            for (int i = 0; i < 100 && rest.containsKey(owner); i++) owner = rest.get(owner); // the rest of a rest
            if (rest.containsKey(owner)) continue;
            for (Reference r : getReferencesTo(e.getKey()))
                if (r.getReferenceType().isCall() && getInstructionAt(r.getFromAddress()) != null) getInstructionAt(r.getFromAddress()).setFlowOverride(FlowOverride.BRANCH);
            removeFunctionAt(e.getKey());
            owners.add(owner);
        }
        // The function in front of a call through a register, which ends in it, may have been cut off where Ghidra did not know yet where its jumps go.
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            if (!isRegisterCall(f) || !isCalled(f)) continue;
            Instruction before = getInstructionBefore(f.getEntryPoint());
            if (before == null || !before.getMaxAddress().next().equals(f.getEntryPoint()) || !before.hasFallthrough()) continue;
            Function owner = getFunctionContaining(before.getAddress());
            if (owner != null) owners.add(owner.getEntryPoint());
        }
        for (Address a : owners) if (getFunctionAt(a) != null) CreateFunctionCmd.fixupFunctionBody(currentProgram, getFunctionAt(a), monitor);
        return rest.size();
    }

    /** A BL that counts as a long jump can still be a call: what it goes to saves the way back itself, or shares its code with others.
     *  Then the code behind it belongs to the function too. Behind a real long jump are constants, or code that something else goes to. */
    private int codeBehindJumps() throws Exception {
        int found = 0;
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            java.util.ArrayDeque<Address> todo = new java.util.ArrayDeque<>();
            for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true))
                if (i.getLength() == 4 && i.getMnemonicString().equalsIgnoreCase("bl") && i.getFlowOverride() == FlowOverride.BRANCH) todo.add(i.getMaxAddress().next());
            while (!todo.isEmpty()) {
                Address behind = todo.remove();
                if (f.getBody().contains(behind)) continue;
                ghidra.program.model.address.AddressSet part = connected(f, behind);
                if (part == null) continue;
                f.setBody(f.getBody().union(part));
                found++;
                for (Instruction i : currentProgram.getListing().getInstructions(part, true))
                    if (i.getLength() == 4 && i.getMnemonicString().equalsIgnoreCase("bl") && i.getFlowOverride() == FlowOverride.BRANCH) todo.add(i.getMaxAddress().next());
            }
        }
        return found;
    }

    /** All code from here that is in no function yet, up to where it ends or goes back into this one. None: some of it is no code. */
    private ghidra.program.model.address.AddressSet connected(Function f, Address from) throws Exception {
        ghidra.program.model.address.AddressSet part = new ghidra.program.model.address.AddressSet();
        java.util.ArrayDeque<Address> todo = new java.util.ArrayDeque<>(java.util.List.of(from));
        while (!todo.isEmpty()) {
            Address at = todo.remove();
            if (part.contains(at) || f.getBody().contains(at)) continue;
            Function other = getFunctionContaining(at);
            if (other != null) { if (at.equals(from)) return null; continue; }
            Instruction i = getInstructionAt(at);
            if (i == null || part.getNumAddresses() > 0x4000 || getShort(at) == 0) return null;
            for (Reference r : getReferencesTo(at)) if (r.getReferenceType().isData()) return null;
            part.add(i.getMinAddress(), i.getMaxAddress());
            if (i.getFallThrough() != null) todo.add(i.getFallThrough());
            if (!i.getFlowType().isCall()) for (Address to : i.getFlows()) todo.add(to);
        }
        return part;
    }

    /** Library code written by hand has functions that begin in the middle of others and share their end. Whatever another function calls is a function of its own. */
    private int separateEntries() throws Exception {
        java.util.TreeSet<Address> starts = new java.util.TreeSet<>();
        for (Instruction i : currentProgram.getListing().getInstructions(true)) {
            if (i.getLength() != 4 || !i.getMnemonicString().toLowerCase().matches("blx?")) continue;
            Function from = getFunctionContaining(i.getAddress());
            if (from == null) continue;
            for (Address to : i.getFlows()) {
                if (getInstructionAt(to) == null || getFunctionAt(to) != null) continue;
                Function owner = getFunctionContaining(to);
                if (owner != null && owner.equals(from)) continue;
                if (owner != null) {
                    Instruction prev = getInstructionBefore(to);
                    boolean fallthrough = prev != null && prev.getMaxAddress().next().equals(to) && prev.hasFallthrough() && owner.getBody().contains(prev.getAddress());
                    boolean toPrologue = (getShort(to) & 0xff00) == 0xb500 || (getInt(to) & 0xffff4000) == 0xe92d4000;
                    boolean fromPrologue = (getShort(from.getEntryPoint()) & 0xff00) == 0xb500 || (getInt(from.getEntryPoint()) & 0xffff4000) == 0xe92d4000;
                    if (fallthrough && !toPrologue && !fromPrologue) continue;
                }
                starts.add(to);
            }
        }
        int made = 0;
        for (Address at : starts) if (getFunctionAt(at) == null && createFunction(at, null) != null) made++;
        return made;
    }

    /** Only bx rN: the code goes on wherever the register says, never after it. */
    private boolean isRegisterCall(Function f) {
        Instruction i = getInstructionAt(f.getEntryPoint());
        return i != null && i.getLength() == 2 && i.getMnemonicString().equalsIgnoreCase("bx") && !i.toString().toLowerCase().matches(".*(lr|pc)");
    }

    /** bx pc: from Thumb to ARM code. Ghidra knows those. */
    private boolean isBridge(Function f) {
        Instruction i = getInstructionAt(f.getEntryPoint());
        return i != null && i.toString().toLowerCase().matches("bx\\s+pc");
    }

    private int showRegisterCalls() {
        int shown = 0;
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            Instruction i = getInstructionAt(f.getEntryPoint());
            if (!isRegisterCall(f)) continue;
            i.setFlowOverride(FlowOverride.CALL_RETURN);
            f.setInline(true);
            shown++;
        }
        return shown;
    }

    private int markConstants() throws Exception {
        int marked = 0;
        for (Instruction i : currentProgram.getListing().getInstructions(true)) {
            if (monitor.isCancelled()) return marked;
            long pc = i.getAddress().getOffset();
            Address at;
            if (i.getLength() == 2) {
                int code = i.getShort(0) & 0xffff;
                if ((code & 0xf800) != 0x4800) continue;
                at = i.getAddress().getNewAddress(((pc + 4) & ~3L) + (code & 0xff) * 4);
            } else {
                int code = i.getInt(0);
                if ((code & 0x0f7f0000) != 0x051f0000) continue;
                int off = code & 0xfff;
                at = i.getAddress().getNewAddress(pc + 8 + ((code & 0x00800000) != 0 ? off : -off));
            }
            MemoryBlock block = currentProgram.getMemory().getBlock(at);
            if (block == null || !block.isInitialized() || getInstructionContaining(at) != null) continue;
            Data data = getDataAt(at);
            if (data == null || !data.isDefined()) {
                try { data = createDWord(at); } catch (Exception taken) { continue; }
            }
            if (data == null) continue;
            if (block.isWrite()) MutabilitySettingsDefinition.DEF.setChoice(data, MutabilitySettingsDefinition.CONSTANT);
            marked++;
        }
        return marked;
    }
}
