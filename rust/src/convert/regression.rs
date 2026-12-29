//! Tiny generated cartridges exercise both modes without accessing other projects.
use super::*;
use serde_json::json;
// Cross-check the hand-encoded fixtures with an independent assembler when
// the Arm toolchain is present. Never compile user input or execute its output.
fn assemble(root: &Path, dir: &Path, mode: &str, expected: &[u8]) -> Res<bool> {
    let (Some(gcc), Some(copy)) = (
        crate::memory::arm_tool(root, "gcc"),
        crate::memory::arm_tool(root, "objcopy"),
    ) else {
        return Ok(false);
    };
    let body = match mode {
        "arm" => "mov r1, #42\nstr r1, [r0]\nb .",
        "thumb" => "add r2, pc, #1\nbx r2\n.thumb\nmovs r1, #54\nstr r1, [r0]\nb .\nb .",
        _ => return Err("Unknown CPU mode".into()),
    };
    fs::write(
        dir.join("probe.s"),
        format!(".syntax unified\n.text\n.arm\nmov r0, #0x02000000\n{body}\n"),
    )
    .map_err(|e| e.to_string())?;
    for args in [
        cmd![gcc, "-mcpu=arm7tdmi", "-c", "probe.s", "-o", "probe.o"],
        cmd![copy, "-O", "binary", "-j", ".text", "probe.o", "probe.bin"],
    ] {
        let result = crate::leash::output(&args, dir, 15)?;
        if result.code != 0 {
            return Err(result.text);
        }
    }
    if fs::read(dir.join("probe.bin")).map_err(|e| e.to_string())? != expected {
        return Err(format!(
            "GNU assembler disagrees with the synthetic {mode} program"
        ));
    }
    Ok(true)
}

pub(super) fn check(root: &Path, exe: &Path, p: &Places) -> Res<()> {
    let _scope = crate::record::step("Recovery / synthetic regression suite");
    let tmp = tempfile::Builder::new()
        .prefix("rom2rust-checks-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let mut checks = vec![];
    for (name, code, pc, value) in [
        (
            "arm",
            vec![0xe3a00402u32, 0xe3a0102a, 0xe5801000, 0xeafffffe],
            0x080000c8u32,
            42u32,
        ),
        (
            "thumb",
            vec![0xe3a00402, 0xe28f2001, 0xe12fff12, 0x60012136, 0xe7fee7fe],
            0x080000ce,
            54,
        ),
    ] {
        let mut rom = vec![0u8; 32768];
        rom[0xb2] = 0x96;
        rom[..4].copy_from_slice(&0xea00002eu32.to_le_bytes());
        let end = 0xc0 + code.len() * 4;
        for (slot, op) in rom[0xc0..].chunks_exact_mut(4).zip(code) {
            slot.copy_from_slice(&op.to_le_bytes());
        }
        let assembly = match assemble(root, tmp.path(), name, &rom[0xc0..end]) {
            Ok(true) => "matched".to_owned(),
            Ok(false) => "unavailable".to_owned(),
            Err(e) => {
                // An optional tool failure must not disable the original CPU checks.
                eprintln!("Optional Arm toolchain check for {name} failed: {e}");
                "failed".to_owned()
            }
        };
        let input = tmp.path().join(format!("{name}.gba"));
        let out = tmp.path().join(name);
        fs::write(&input, rom).map_err(|e| e.to_string())?;
        step(
            root,
            exe,
            "Check synthetic cartridge",
            cmd![
                "emulate",
                &input,
                "--out",
                &out,
                "--frames",
                "1",
                "--ram",
                "--at",
                "1",
                "--writes",
                "1",
                "--no-sound"
            ],
            tmp.path(),
        )?;
        let trace = any_text(&out.join("writes.tsv"))?;
        let memory = fs::read(out.join("000001.ewram.bin")).map_err(|e| e.to_string())?;
        let (store,cycle) = trace.trim().rsplit_once('\t').ok_or("Missing store timestamp")?;
        let cycle = cycle.parse::<u64>().map_err(|e|e.to_string())?;
        let passed = store == format!("1\t{pc:08x}\t02000000\t4\t{value:08x}\t{name}")
            && memory.get(..4) == Some(&value.to_le_bytes()[..]);
        let decoded = super::gameplay::instruction(root, &input, pc, name);
        checks.push(
            json!({"program":name,"passed":passed,"instruction":decoded,"gnu_assembly":assembly,"cycle":cycle}),
        );
        if !passed {
            return Err(format!(
                "Regression in synthetic {name} CPU write or memory. Conversion stopped before modifying cards."
            ));
        }
    }
    cards::write_whole(
        &p.folder.join("regression.json"),
        &json!({"recorder":crate::rom_calls::RECORDER,"checks":checks}).to_string(),
    )
}

#[test]
fn installed_gnu_tools_agree_on_both_store_instructions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    if ["gcc", "objcopy", "objdump"]
        .iter()
        .any(|tool| crate::memory::arm_tool(root, tool).is_none())
    {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (mode, code, pc) in [
        (
            "arm",
            vec![0xe3a00402u32, 0xe3a0102a, 0xe5801000, 0xeafffffe],
            0x08000008,
        ),
        (
            "thumb",
            vec![
                0xe3a00402u32,
                0xe28f2001,
                0xe12fff12,
                0x60012136,
                0xe7fee7fe,
            ],
            0x0800000e,
        ),
    ] {
        let bytes: Vec<_> = code.into_iter().flat_map(u32::to_le_bytes).collect();
        assert!(assemble(root, dir.path(), mode, &bytes).unwrap());
        let decoded =
            super::gameplay::instruction(root, &dir.path().join("probe.bin"), pc, mode).unwrap();
        assert!(decoded.contains("str r1, [r0"), "{decoded}");
    }
}
