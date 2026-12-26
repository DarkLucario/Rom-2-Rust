// 1. Finds ARM and Thumb functions that are only reached through a pointer, now that it is known what is code and what is a constant.
// 2. ARM code keeps constants between functions. When the program runs from RAM, Ghidra thinks that they may change.
//    This marks each one that an instruction loads directly as constant, so the pseudo-C shows its value.
// 3. In long functions the compiler jumps with a call instruction (BL), because it reaches further. Ghidra then cuts the function in two there: this joins it again.
// 4. Small functions that only jump to the address in a register (_call_via_r3) are shown where they are used, as the call that they make.
// 5. Small functions that only call the console's BIOS get the arguments that the BIOS function takes.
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

    /** Does an instruction read this constant? */
    private boolean isLoaded(Address at) {
        for (Reference r : getReferencesTo(at)) if (r.getReferenceType().isRead() && getInstructionAt(r.getFromAddress()) != null) return true;
        return false;
    }

    private int pointedFunctions() throws Exception {
        java.util.TreeMap<Address, Boolean> targets = new java.util.TreeMap<>(); // address, and whether it is Thumb code
        java.util.HashSet<Address> loaded = new java.util.HashSet<>();
        for (MemoryBlock from : currentProgram.getMemory().getBlocks()) {
            if (!from.isInitialized()) continue;
            byte[] b = new byte[(int) from.getSize()];
            from.getBytes(from.getStart(), b);
            for (int i = 0; i + 3 < b.length; i += 4) {
                boolean thumb = (b[i] & 1) != 0;
                if (!thumb && (b[i] & 3) != 0) continue;
                long to = (b[i] & 0xfeL) | (b[i + 1] & 0xffL) << 8 | (b[i + 2] & 0xffL) << 16 | (b[i + 3] & 0xffL) << 24;
                for (MemoryBlock block : new MemoryBlock[] { from, currentProgram.getMemory().getBlocks()[0], currentProgram.getMemory().getBlock("PROGRAM") }) {
                    if (block == null || !block.isInitialized() || !block.isExecute()) continue;
                    long start = block.getStart().getOffset();
                    if (to < start || to >= start + block.getSize()) continue;
                    targets.put(block.getStart().getNewAddress(to), thumb);
                    if (thumb && isLoaded(from.getStart().add(i))) loaded.add(block.getStart().getNewAddress(to));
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
                if (block != null && block.isInitialized() && block.isExecute()) targets.put(i.getAddress().getNewAddress(to - 1), true);
            } catch (ghidra.program.model.mem.MemoryAccessException e) {
                continue;
            }
        }
        int made = 0;
        for (boolean more = true; more && !monitor.isCancelled();) { // each one found can be the end that the next one follows
            more = false;
            for (var it = targets.entrySet().iterator(); it.hasNext() && !monitor.isCancelled();) {
                var next = it.next();
                Address at = next.getKey();
                boolean thumb = next.getValue(); // read before remove(), which may reuse the entry
                if (!mayStart(at, loaded.contains(at))) continue;
                // An even pointer may as well point to data. ARM functions practically always begin with an unconditional instruction.
                if (!thumb && (getByte(at.add(3)) & 0xf0) != 0xe0) continue;
                it.remove();
                if (getInstructionAt(at) == null) new ArmDisassembleCommand(at, null, thumb).applyTo(currentProgram, monitor);
                if (getInstructionAt(at) != null && getFunctionAt(at) == null && createFunction(at, null) != null) made++;
                more = true;
            }
            if (more) markConstants();
        }
        return made;
    }

    @Override
    public void run() throws Exception {
        if (!currentProgram.getLanguageID().getIdAsString().startsWith("ARM")) return;
        markConstants();
        int made = 0;
        for (int round = 0, more; round < 5 && (more = pointedFunctions()) > 0; round++) { // only after the analysis is it known what the new code uses, and so where the next function can start
            made += more;
            analyzeChanges(currentProgram);
        }
        println("POINTED " + made + " more functions, CONSTANTS " + markConstants() + ", ENDLESS " + withoutEnd() + " removed");
        println("PADDING " + withoutPadding() + " starts moved");
        println("JOINED " + joinLongJumps() + " functions, SEPARATED " + separateEntries() + ", SHOWN " + showRegisterCalls() + " calls through a register, " + describeBios() + " of the BIOS");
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
        int[] takes = { 0, 1, 0, 0, 2, 0, 2, 2, 1, 1, 2, 3, 3, 0, 3, 4, 3, 2, 2, 2, 2, 2, 2, 2, 2 };
        int done = 0;
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            Instruction i = getInstructionAt(f.getEntryPoint());
            if (i == null || i.getLength() != 2 || (i.getShort(0) & 0xff00) != 0xdf00) continue;
            int n = i.getShort(0) & 0xff;
            ParameterImpl[] p = new ParameterImpl[n < takes.length ? takes[n] : 0];
            for (int k = 0; k < p.length; k++) p[k] = new ParameterImpl("param_" + (k + 1), new Undefined4DataType(), currentProgram);
            boolean gives = n >= 6 && n <= 10;
            f.updateFunction("__stdcall", new ReturnParameterImpl(gives ? new Undefined4DataType() : VoidDataType.dataType, currentProgram), Function.FunctionUpdateType.DYNAMIC_STORAGE_ALL_PARAMS, true, SourceType.USER_DEFINED, p);
            done++;
        }
        return done;
    }

    /** Is this only the rest of another function? It gives back a stack that it never took, and one function alone "calls" it or also jumps there. */
    private Function restOf(Function f) {
        if (isBridge(f) || f.isThunk()) return null;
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
        for (Address a : owners) if (getFunctionAt(a) != null) CreateFunctionCmd.fixupFunctionBody(currentProgram, getFunctionAt(a), monitor);
        return rest.size();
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
                if (owner == null || !owner.equals(from)) starts.add(to);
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
