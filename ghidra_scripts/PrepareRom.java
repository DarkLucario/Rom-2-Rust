// Lays out a cartridge ROM in memory and marks where functions start. The plan is written by rust/src/roms.rs.
//@category Rom-2-Rust
import ghidra.app.cmd.disassemble.ArmDisassembleCommand;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.*;
import ghidra.program.model.mem.*;
import ghidra.program.model.symbol.SourceType;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;

public class PrepareRom extends GhidraScript {
    private final Map<String, AddressSpace> spaces = new HashMap<>();

    private Address at(String part, String hex) { return spaces.get(part).getAddress(Long.parseLong(hex, 16)); }

    @Override
    public void run() throws Exception {
        // It only guesses, and a wrong guess cuts off the code behind every call of that function. A ROM has no library whose functions are known to end the program.
        setAnalysisOption(currentProgram, "Non-Returning Functions - Discovered", "false");
        Memory memory = currentProgram.getMemory();
        AddressSpace normal = currentProgram.getAddressFactory().getDefaultAddressSpace();
        spaces.put("-", normal);
        int functions = 0, failed = 0;
        // Graphics and sound are full of numbers that look like pointer tables or the start of a function. On a large ROM these
        // searches take data for code, never finish or run out of memory. roms.rs and FinishRom.java look more carefully.
        if (currentProgram.getLanguageID().getIdAsString().startsWith("ARM")) {
            var opts = getCurrentAnalysisOptionsAndValues(currentProgram);
            for (String search : new String[] { "Create Address Tables", "Function Start Search", "Demangler GNU", "Demangler Microsoft", "Embedded Media", "Apply Data Archives" }) {
                if (opts.containsKey(search)) setAnalysisOption(currentProgram, search, "false");
            }
        }
        for (String line : Files.readAllLines(Path.of(getScriptArgs()[0]), StandardCharsets.UTF_8)) {
            if (monitor.isCancelled()) return;
            String[] p = line.split("\t");
            switch (p[0]) {
                case "main" -> { // constants in read-only memory are shown as values
                    MemoryBlock block = memory.getBlocks()[0];
                    block.setName("PROGRAM");
                    block.setPermissions(true, p[1].equals("ram"), true);
                }
                case "data" -> { // from here to the end (or to p[2]) there is no code
                    Address from = at("-", p[1]);
                    MemoryBlock owner = memory.getBlock(from);
                    if (owner == null || !owner.isExecute()) break;
                    if (from.compareTo(owner.getStart()) > 0) memory.split(owner, from);
                    MemoryBlock data = memory.getBlock(from);
                    String name = memory.getBlock("DATA") == null ? "DATA" : "DATA_" + p[1];
                    data.setName(name);
                    data.setPermissions(true, false, false);
                    if (p.length > 2) {
                        Address to = at("-", p[2]);
                        if (to.compareTo(data.getStart()) > 0 && to.compareTo(data.getEnd()) <= 0) {
                            memory.split(data, to);
                            MemoryBlock rest = memory.getBlock(to);
                            rest.setName("PROGRAM_" + p[2]);
                            rest.setPermissions(true, false, true);
                        }
                    }
                }
                case "part" -> {
                    byte[] bytes = Files.readAllBytes(Path.of(p[3]));
                    MemoryBlock block = memory.createInitializedBlock(p[1], at("-", p[2]), new ByteArrayInputStream(bytes), bytes.length, monitor, p[4].equals("shared"));
                    block.setPermissions(true, p[5].contains("w") && !currentProgram.getLanguageID().getIdAsString().startsWith("6502"), p[5].contains("x"));
                    spaces.put(p[1], block.getStart().getAddressSpace());
                }
                case "block" -> { // the plan may ask for memory that is partly used: only the free pieces are made
                    AddressSet free = new AddressSet(at("-", p[2]), at("-", p[2]).add(Long.parseLong(p[3], 16) - 1));
                    for (AddressRange r : free.subtract(memory)) {
                        MemoryBlock block = memory.createUninitializedBlock(p[1], r.getMinAddress(), r.getLength(), false);
                        block.setPermissions(true, p[4].contains("w"), p[4].contains("x"));
                        block.setVolatile(p[4].contains("v"));
                    }
                }
                case "constants" -> setAnalysisOption(currentProgram, "ARM Constant Reference Analyzer", "false"); // FinishRom.java does its work: see Constants there
                case "label" -> createLabel(at("-", p[1]), p[2], true, SourceType.IMPORTED);
                case "code" -> {
                    Address start = at(p[1], p[2]);
                    if (p[3].equals("-")) disassemble(start);
                    else new ArmDisassembleCommand(start, null, p[3].equals("T")).applyTo(currentProgram, monitor);
                    if (getInstructionAt(start) == null || (getFunctionAt(start) == null && createFunction(start, p[4].equals("-") ? null : p[4]) == null)) failed++;
                    else functions++;
                    if (!p[4].equals("-")) addEntryPoint(start);
                }
                default -> throw new IllegalArgumentException(line);
            }
        }
        println("PREPARED " + functions + " function starts, " + failed + " were not code");
    }
}
