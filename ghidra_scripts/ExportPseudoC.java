// Writes every recovered function as pseudo-C, one after the other. Used by rust/src/split.rs.
// With a second argument "rom", functions that run into data are only named: in a ROM they are nearly always data read as code.
// When the first argument ends in *, that stands for the name of the program: several can be read in one run. The file gets its ending .c when it is whole.
// Then functions.tsv, next to the pseudo-C, says where each function is and how it takes its arguments: rust/src/rom_calls.rs runs them one by one.
//@category Rom-2-Rust
import ghidra.app.decompiler.*;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.address.AddressRange;
import ghidra.program.model.address.AddressSet;
import ghidra.program.model.data.Pointer;
import ghidra.program.model.lang.Register;
import ghidra.program.model.listing.*;
import ghidra.program.model.pcode.*;
import java.io.*;
import java.nio.charset.StandardCharsets;

public class ExportPseudoC extends GhidraScript {
    /** Name, address, T (Thumb) or A (ARM), first-last addresses of its code, arguments (r0:4 is a register with 4 bytes, s8:2 is on the stack, * is a pointer), bytes of its result. */
    private String describe(Function f, DecompileResults r) {
        StringBuilder code = new StringBuilder(), arguments = new StringBuilder();
        for (AddressRange a : whole(f)) code.append(code.length() > 0 ? "," : "").append(a.getMinAddress()).append('-').append(a.getMaxAddress());
        Register mode = currentProgram.getRegister("TMode");
        var thumb = mode == null ? null : currentProgram.getProgramContext().getValue(mode, f.getEntryPoint(), false);
        FunctionPrototype p = r.getHighFunction().getFunctionPrototype();
        for (int i = 0; i < p.getNumParams(); i++) {
            HighSymbol s = p.getParam(i);
            arguments.append(i > 0 ? "," : "");
            for (Varnode v : s.getStorage().getVarnodes()) {
                Register reg = currentProgram.getRegister(v.getAddress(), v.getSize());
                if (reg == null) reg = currentProgram.getRegister(v.getAddress());
                while (reg != null && reg.getParentRegister() != null && v.getSize() < 4) reg = reg.getParentRegister();
                String at = v.getAddress().isStackAddress() ? "s" + v.getAddress().getOffset() : reg != null ? reg.getName().toLowerCase() : "?";
                arguments.append(at).append(':').append(v.getSize()).append(s.getDataType() instanceof Pointer ? "*" : "").append('+');
            }
            if (arguments.length() > 0 && arguments.charAt(arguments.length() - 1) == '+') arguments.setLength(arguments.length() - 1);
        }
        return f.getName() + "\t" + f.getEntryPoint() + "\t" + (thumb != null && thumb.signum() != 0 ? "T" : "A") + "\t" + code + "\t"
            + (arguments.length() > 0 ? arguments : "-") + "\t" + (p.getReturnType() == null || p.getReturnType().getLength() < 0 ? 0 : p.getReturnType() instanceof ghidra.program.model.data.VoidDataType ? 0 : p.getReturnType().getLength()) + "\n";
    }

    /** What the C does not say about the memory that a function uses. Function, name, address, bytes of one item, type. For a text the name is the text in quotes. */
    private String memory(Function f, DecompileResults r) {
        StringBuilder out = new StringBuilder();
        java.util.Set<String> seen = new java.util.HashSet<>();
        var symbols = r.getHighFunction().getGlobalSymbolMap().getSymbols();
        while (symbols.hasNext()) {
            HighSymbol s = symbols.next();
            var type = s.getDataType();
            while (type instanceof ghidra.program.model.data.Array a) type = a.getDataType();
            if (type == null || type instanceof ghidra.program.model.data.FunctionDefinition || s.getStorage().getMinAddress() == null || !seen.add(s.getName())) continue;
            out.append(f.getEntryPoint() + "\t" + s.getName() + "\t" + s.getStorage().getMinAddress() + "\t" + type.getLength() + "\t" + type.getName() + "\n");
        }
        var ops = r.getHighFunction().getPcodeOps();
        while (ops.hasNext()) for (Varnode v : ops.next().getInputs()) if (v.isConstant() && v.getSize() == 4) {
            String text = textAt(v.getOffset());
            if (text != null && seen.add(v.getOffset() + text)) out.append(f.getEntryPoint() + "\t\"" + text + "\"\t" + Long.toHexString(v.getOffset()) + "\t1\tchar\n");
        }
        return out.toString();
    }

    /** The C, with a mark where it does not show whether an operation takes its numbers as signed. This decides about the result, and the types of a longer expression are only in the decompiler's head. */
    private String marked(Function f, DecompileResults r) {
        String plain = r.getDecompiledFunction().getC();
        StringBuilder same = new StringBuilder(), out = new StringBuilder();
        for (ClangLine line : new PrettyPrinter(f, r.getCCodeMarkup(), new ghidra.program.model.symbol.IdentityNameTransformer()).getLines()) {
            same.append(line.getIndentString());
            out.append(line.getIndentString());
            for (ClangToken t : line.getAllTokens()) {
                same.append(t.getText());
                out.append(t.getText());
                if (t instanceof ClangOpToken && t.getPcodeOp() != null) out.append(sign(t.getText(), t.getPcodeOp()));
            }
            same.append('\n');
            out.append('\n');
        }
        return same.toString().trim().equals(plain.replace("\r", "").trim()) ? out.toString() : plain;
    }

    private String sign(String text, PcodeOp op) {
        if (!text.matches("<|>|<=|>=|>>|/|%")) return "";
        String mark = switch (op.getOpcode()) {
            case PcodeOp.INT_LESS, PcodeOp.INT_LESSEQUAL, PcodeOp.INT_RIGHT, PcodeOp.INT_DIV, PcodeOp.INT_REM -> "/*u32*/";
            case PcodeOp.INT_SLESS, PcodeOp.INT_SLESSEQUAL, PcodeOp.INT_SRIGHT, PcodeOp.INT_SDIV, PcodeOp.INT_SREM -> "/*i32*/";
            default -> "";
        };
        for (int i = 0; i < (text.equals(">>") ? 1 : 2); i++) { // a variable has its type written down, a calculation has not
            Varnode v = op.getInput(i);
            if (!v.isConstant() && v.getHigh() instanceof HighOther) return mark;
        }
        return "";
    }

    private String place(Varnode v) {
        if (v == null) return "-";
        String space = v.isConstant() ? "c" : v.isRegister() ? "r" : v.isUnique() ? "u" : "m";
        return space + ":" + Long.toHexString(v.getOffset()) + ":" + v.getSize();
    }

    /** All code that a function runs. Hand-written functions (division, floating point) jump into the middle of each other, or to an ending that they share. Ghidra gives such a piece to one
     *  function only, or to none, and the others would jump to a place that has no name. */
    private AddressSet whole(Function f) {
        AddressSet all = new AddressSet(f.getBody());
        java.util.ArrayDeque<Instruction> todo = new java.util.ArrayDeque<>();
        for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true)) todo.add(i);
        for (int more = 0; !todo.isEmpty() && more < 4000;) {
            Instruction i = todo.remove();
            java.util.List<Address> next = new java.util.ArrayList<>();
            if (i.getFlowType().isJump() && !i.getFlowType().isComputed()) next.addAll(java.util.Arrays.asList(i.getFlows()));
            if (i.getFallThrough() != null && !f.getBody().contains(i.getAddress())) next.add(i.getFallThrough());
            for (Address a : next) {
                Instruction to = getInstructionAt(a);
                if (to == null || all.contains(a) || getFunctionAt(a) != null) continue;
                all.add(to.getMinAddress(), to.getMaxAddress());
                todo.add(to);
                more++;
            }
        }
        return all;
    }

    /** The exact meaning of every instruction, for rust/src/lift.rs. One line for each thing, the first letter says what:
     *  F function: address, name. I instruction: address, the one after it (or -), text. P operation of that instruction: name, output, inputs, each as space:offset:bytes
     *  (c constant, r register, u only inside this instruction, m memory). J where a computed jump goes. */
    private void instructions(Function f, PrintWriter out) {
        out.print("F\t" + f.getEntryPoint() + "\t" + f.getName() + "\n");
        for (Instruction i : currentProgram.getListing().getInstructions(whole(f), true)) {
            out.print("I\t" + i.getAddress() + "\t" + (i.getFallThrough() == null ? "-" : i.getFallThrough()) + "\t" + i + "\n");
            for (PcodeOp op : i.getPcode(true)) {
                out.print("P\t" + (op.getOpcode() == PcodeOp.CALLOTHER ? "CALLOTHER " + currentProgram.getLanguage().getUserDefinedOpName((int) op.getInput(0).getOffset()) : op.getMnemonic()) + "\t" + place(op.getOutput()));
                for (Varnode v : op.getInputs()) out.print("\t" + place(v));
                out.print("\n");
            }
            if (i.getFlowType().isComputed() && i.getFlowType().isJump()) {
                java.util.TreeSet<String> to = new java.util.TreeSet<>();
                for (var ref : i.getReferencesFrom()) if (ref.getReferenceType().isJump() && ref.getReferenceType().isComputed()) to.add(ref.getToAddress().toString());
                if (!to.isEmpty()) out.print("J\t" + String.join("\t", to) + "\n");
            }
        }
    }

    /** What the instructions need besides: R register: offset, bytes, name. T a function that only goes on to another one: from, to. V one that only jumps to the address in a register: address, register. */
    private void surroundings(PrintWriter out) {
        out.print("E\t" + (currentProgram.getLanguage().isBigEndian() ? "big" : "little") + "\t" + currentProgram.getLanguageID() + "\n");
        for (Register r : currentProgram.getLanguage().getRegisters()) if (r.isBaseRegister() && !r.isProcessorContext()) out.print("R\t" + Long.toHexString(r.getOffset()) + "\t" + r.getMinimumByteSize() + "\t" + r.getName() + "\n");
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            if (f.isThunk() && f.getThunkedFunction(true) != null) out.print("T\t" + f.getEntryPoint() + "\t" + f.getThunkedFunction(true).getEntryPoint() + "\n");
            Instruction i = getInstructionAt(f.getEntryPoint());
            if (f.isInline() && i != null && i.getNumOperands() > 0 && i.getRegister(0) != null) out.print("V\t" + f.getEntryPoint() + "\t" + Long.toHexString(i.getRegister(0).getOffset()) + "\n");
        }
    }

    private String textAt(long at) {
        StringBuilder text = new StringBuilder();
        try {
            Address a = toAddr(at);
            if (currentProgram.getMemory().getBlock(a) == null || at < 0x01000000L) return null;
            for (byte b; (b = getByte(a)) != 0; a = a.add(1)) {
                if (text.length() > 300 || (b < 32 || b > 126) && b != '\n' && b != '\t' && b != '\r') return null;
                text.append(b == '\n' ? "\\n" : b == '\t' ? "\\t" : b == '\r' ? "\\r" : b == '"' ? "\\\"" : b == '\\' ? "\\\\" : String.valueOf((char) b));
            }
        } catch (Exception e) {
            return null;
        }
        return text.length() > 1 ? text.toString() : null;
    }

    // Cache only complete, successful exports. Never deserialize Java objects
    // from projects. One tab-separated row per address, with encoded text.
    private static String encode(String s) {
        return java.util.Base64.getEncoder().encodeToString(s.getBytes(StandardCharsets.UTF_8));
    }
    private static String decode(String s) {
        return new String(java.util.Base64.getDecoder().decode(s), StandardCharsets.UTF_8);
    }
    private String signature(Function f) {
        StringBuilder s = new StringBuilder();
        s.append(f.getPrototypeString(true,true)).append('\t').append(f.getSignatureSource())
         .append('\t').append(f.hasCustomVariableStorage()).append('\t').append(f.hasVarArgs())
         .append('\t').append(f.hasNoReturn()).append('\t').append(f.getReturn().getVariableStorage())
         .append('\t').append(f.getCallingConventionName());
        for (Parameter p : f.getParameters()) s.append('\n').append(p.getName()).append('\t')
            .append(p.getDataType().getPathName()).append('\t').append(p.getVariableStorage().getSerializationString());
        return s.toString();
    }

    // A clean import has not interned all primitive types created by the
    // decompiler. Resolve built-ins without guessing the size of a pointer.
    private ghidra.program.model.data.DataType parameterType(String path) {
        var manager = currentProgram.getDataTypeManager();
        var type = manager.getDataType(path);
        if (type != null) return type;
        if (path.endsWith(" *")) {
            var base = parameterType(path.substring(0,path.length()-2));
            return base == null ? null : new ghidra.program.model.data.PointerDataType(base,manager);
        }
        return ghidra.program.model.data.BuiltInDataTypeManager.getDataTypeManager().getDataType(path);
    }

    private boolean restore(Function f, String saved) {
        if (signature(f).equals(saved)) return true;
        if (f.getSignatureSource() == ghidra.program.model.symbol.SourceType.USER_DEFINED) return false;
        try {
            String[] lines = saved.split("\n"), head = lines[0].split("\t");
            if (!head[1].equals("ANALYSIS")) return false;
            java.util.List<Parameter> args = new java.util.ArrayList<>();
            for (int i=1; i<lines.length; i++) {
                String[] x = lines[i].split("\t");
                var type = parameterType(x[1]);
                if (type == null) return false;
                args.add(new ParameterImpl(x[0], type, VariableStorage.deserialize(currentProgram,x[2]), currentProgram));
            }
            f.updateFunction(head[6], null, args, Boolean.parseBoolean(head[2]) ? Function.FunctionUpdateType.CUSTOM_STORAGE :
                Function.FunctionUpdateType.DYNAMIC_STORAGE_ALL_PARAMS, true, ghidra.program.model.symbol.SourceType.ANALYSIS);
            f.setVarArgs(Boolean.parseBoolean(head[3]));
            f.setSignatureSource(ghidra.program.model.symbol.SourceType.ANALYSIS);
            return signature(f).equals(saved);
        } catch (Exception incompatible) {
            return false;
        }
    }

    private final java.util.Map<String,String[]> prior = new java.util.HashMap<>();
    private final java.util.Map<String,String> hashes = new java.util.HashMap<>();
    private final java.util.Map<String,java.util.Set<String>> calls = new java.util.HashMap<>();
    private final java.util.Set<String> dirty = new java.util.HashSet<>();

    private void plan(String source) throws Exception {
        if (!source.equals("NONE")) {
            try (BufferedReader in = java.nio.file.Files.newBufferedReader(java.nio.file.Path.of(source))) {
                for (String row; (row = in.readLine()) != null;) {
                    String[] fields = row.split("\t",-1);
                    if (fields.length != 7) throw new IOException("Invalid function cache");
                    prior.put(fields[0],fields);
                }
            }
        }
        var digest = java.security.MessageDigest.getInstance("SHA-256");
        var users = new java.util.HashMap<String,java.util.Set<String>>();
        for (var old : prior.values()) for (String target : old[2].split(","))
            users.computeIfAbsent(target,k->new java.util.HashSet<>()).add(old[0]);
        for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
            monitor.checkCancelled();
            if (f.isThunk() || f.isExternal() || f.isInline() || f.getBody().getNumAddresses()<2) continue;
            String key = f.getEntryPoint().toString();
            var deps = new java.util.TreeSet<String>();
            calls.put(key,deps);
            StringWriter raw = new StringWriter();
            instructions(f,new PrintWriter(raw));
            StringBuilder state = new StringBuilder(signature(f)).append(f.getBody().getNumAddresses()).append(raw);
            var mode = currentProgram.getRegister("TMode");
            if (mode != null) state.append(currentProgram.getProgramContext().getValue(mode,f.getEntryPoint(),false));
            for (Instruction i : currentProgram.getListing().getInstructions(whole(f),true)) {
                state.append(i.getFlowOverride());
                for (var ref : i.getReferencesFrom()) {
                    Address a = ref.getToAddress();
                    state.append('\n').append(ref.getReferenceType()).append(a);
                    var symbol = currentProgram.getSymbolTable().getPrimarySymbol(a);
                    if (symbol != null) state.append(symbol.getName());
                    var d = getDataContaining(a);
                    if (d != null) state.append(d.getAddress()).append(d.getDataType().getPathName()).append(d.getLength());
                    Function target = getFunctionAt(a);
                    if (target == null) continue;
                    state.append(signature(target)).append(target.isThunk()).append(target.isInline());
                    deps.add(a.toString());
                    users.computeIfAbsent(a.toString(),k->new java.util.HashSet<>()).add(key);
                }
            }
            String hash = java.util.HexFormat.of().formatHex(digest.digest(state.toString().getBytes(StandardCharsets.UTF_8)));
            hashes.put(key,hash);
            String[] old=prior.get(key);
            if (old==null || !old[1].equals(hash)) dirty.add(key);
        }
        for (String old : prior.keySet()) if (!hashes.containsKey(old)) dirty.add(old);
        var queue = new java.util.ArrayDeque<>(dirty);
        while (!queue.isEmpty()) for (String caller : users.getOrDefault(queue.remove(),java.util.Collections.emptySet()))
            if (dirty.add(caller)) queue.add(caller);
    }

    private boolean broken(DecompileResults r) {
        return r != null && r.getDecompiledFunction() != null && r.getDecompiledFunction().getC().contains("halt_baddata()");
    }

    /** A function can go on in RAM, in code that the program puts there later. There is nothing to read there yet: for once such a jump counts as a call. */
    private DecompileResults withoutTheRest(DecompInterface decompiler, Function f, DecompileResults first) {
        var changed = new java.util.LinkedHashMap<Instruction, FlowOverride>();
        for (Instruction i : currentProgram.getListing().getInstructions(f.getBody(), true)) {
            if (!i.getFlowType().isJump() || !i.getFlowType().isComputed()) continue;
            boolean empty = false, code = false;
            for (var r : i.getReferencesFrom()) if (r.getReferenceType().isJump()) {
                var block = currentProgram.getMemory().getBlock(r.getToAddress());
                if (getInstructionAt(r.getToAddress()) != null) code = true;
                else if (block == null || block.isWrite()) empty = true;
            }
            if (empty && !code) changed.put(i, i.getFlowOverride());
        }
        if (changed.isEmpty()) return first;
        for (Instruction i : changed.keySet()) i.setFlowOverride(FlowOverride.CALL_RETURN);
        decompiler.flushCache();
        DecompileResults r = decompiler.decompileFunction(f, 30, monitor);
        for (var e : changed.entrySet()) e.getKey().setFlowOverride(e.getValue());
        decompiler.flushCache();
        return broken(r) || r == null || r.getDecompiledFunction() == null ? first : r;
    }

    @Override
    public void run() throws Exception {
        DecompInterface decompiler = new DecompInterface();
        decompiler.setOptions(new DecompileOptions()); // the normal settings: show the values of constants
        boolean rom = getScriptArgs().length > 1, each = getScriptArgs()[0].endsWith("*");
        String target = each ? getScriptArgs()[0].substring(0, getScriptArgs()[0].length() - 1) + currentProgram.getName() + ".part" : getScriptArgs()[0];
        decompiler.openProgram(currentProgram);
        boolean incremental = getScriptArgs().length > 2;
        int reused = 0, inferred = 0;
        var directory = new File(getScriptArgs()[0]).getAbsoluteFile().getParentFile().toPath();
        if (incremental) plan(getScriptArgs()[2]);
        var dataEntries = new java.util.ArrayList<String>();
        var irqTails = new java.util.ArrayList<String>();
        int written = 0, failed = 0, junk = 0;
        StringBuilder functions = new StringBuilder(), memory = new StringBuilder();
        File exact = rom ? new File(new File(getScriptArgs()[0]).getAbsoluteFile().getParentFile(), "pcode.tsv") : null;
        try (PrintWriter cache = incremental ? new PrintWriter(java.nio.file.Files.newBufferedWriter(directory.resolve(".functions.tsv"))) : null;
             PrintWriter out = new PrintWriter(new OutputStreamWriter(new FileOutputStream(target), StandardCharsets.UTF_8));
             PrintWriter ops = rom ? new PrintWriter(new BufferedWriter(new OutputStreamWriter(new FileOutputStream(exact), StandardCharsets.UTF_8))) : null) {
            if (rom) surroundings(ops);
            if (rom) for (Function f : currentProgram.getFunctionManager().getFunctions(true)) { // first settle the arguments of all, so that every call shows as many as the function takes
                if (monitor.isCancelled()) break;
                if (f.isThunk() || f.isExternal() || f.isInline() || f.getSignatureSource() == ghidra.program.model.symbol.SourceType.USER_DEFINED) continue;
                String key=f.getEntryPoint().toString();
                if (incremental && !dirty.contains(key) && prior.containsKey(key) && restore(f,decode(prior.get(key)[3]))) continue;
                inferred++;
                DecompileResults r = decompiler.decompileFunction(f, 30, monitor);
                if (r != null && r.getHighFunction() != null) HighFunctionDBUtil.commitParamsToDatabase(r.getHighFunction(), true, HighFunctionDBUtil.ReturnCommitOption.NO_COMMIT, ghidra.program.model.symbol.SourceType.ANALYSIS);
            }
            for (Function f : currentProgram.getFunctionManager().getFunctions(true)) {
                if (monitor.isCancelled()) break;
                if (f.isThunk() || f.isExternal() || f.isInline() || f.getBody().getNumAddresses() < 2) continue; // 1 byte: a loader's placeholder, not code
                String key=f.getEntryPoint().toString();
                if (rom && f.getTags().stream().anyMatch(t->t.getName().equals("rom2rust.table"))) {
                    dataEntries.add(f.getName());
                    continue;
                }
                if (rom && f.getTags().stream().anyMatch(t->t.getName().equals("rom2rust.irq_tail"))) {
                    irqTails.add(f.getName());
                    continue;
                }
                String[] old=prior.get(key);
                if (incremental && !dirty.contains(key) && old!=null && signature(f).equals(decode(old[3]))) {
                    out.print("// address " + key + ", " + f.getBody().getNumAddresses() + " bytes\n");
                    out.print(decode(old[4]));
                    functions.append(decode(old[5]));
                    memory.append(decode(old[6]));
                    instructions(f,ops);
                    cache.println(String.join("\t",old));
                    reused++;
                    written++;
                    continue;
                }
                DecompileResults r = decompiler.decompileFunction(f, 30, monitor);
                if (rom && broken(r)) r = withoutTheRest(decompiler, f, r);
                out.print("// address " + f.getEntryPoint() + ", " + f.getBody().getNumAddresses() + " bytes\n");
                if (rom && broken(r)) {
                    out.print("// NOT CODE, or only partly understood: " + f.getName() + ";\n\n");
                    junk++;
                } else if (r != null && r.getDecompiledFunction() != null) {
                    String body = (rom ? marked(f, r) : r.getDecompiledFunction().getC()).replace("\r", "").trim() + "\n\n";
                    out.print(body);
                    written++;
                    if (rom && r.getHighFunction() != null) {
                        String desc = describe(f,r), mem = memory(f,r);
                        functions.append(desc);
                        memory.append(mem);
                        if (incremental) cache.println(String.join("\t",key,hashes.get(key),String.join(",",calls.get(key)),
                            encode(signature(f)),encode(body),encode(desc),encode(mem)));
                        instructions(f, ops);
                    }
                } else {
                    out.print("// NOT RECOVERED: " + f.getName() + ";\n\n");
                    failed++;
                }
            }
            monitor.checkCancelled();
            if (out.checkError() || (rom && ops.checkError()) || (incremental && cache.checkError())) throw new IOException("Incomplete recovery export");
        } finally {
            decompiler.dispose();
        }
        if (each) java.nio.file.Files.move(java.nio.file.Path.of(target), java.nio.file.Path.of(target.substring(0, target.length() - 5) + ".c"), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
        if (rom) java.nio.file.Files.write(directory.resolve("data-entries.tsv"), dataEntries);
        if (rom) java.nio.file.Files.write(directory.resolve("irq-tails.tsv"), irqTails);
        if (rom) java.nio.file.Files.writeString(new File(getScriptArgs()[0]).toPath().resolveSibling("functions.tsv"), functions);
        if (rom) java.nio.file.Files.writeString(new File(getScriptArgs()[0]).toPath().resolveSibling("memory.tsv"), memory);
        if (incremental) {
            String stats = "{\"cached\":" + prior.size() + ",\"invalidated\":" + dirty.size() + ",\"reused\":" + reused + ",\"decompiled\":" + (written + junk + failed - reused) + ",\"inferred\":" + inferred + "}";
            java.nio.file.Files.writeString(directory.resolve("recovery.json"),stats);
            println("INCREMENTAL " + stats);
        }
        println("EXPORTED " + written + " functions, " + failed + " not recovered, " + junk + " not code");
    }
}
