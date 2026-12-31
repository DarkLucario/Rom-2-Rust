//! Phase 5: Classifies C++ files, includes, and symbols into translation vs explicit boundary strategies.
//! Prevents wasting drafting effort on STL internals, Boost, SIMD intrinsics, or runtime JIT emitters.
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Boundary {
    /// Normal emulator source code eligible for `draft_cpp`.
    Translate,
    /// C++ standard library type mapped to `console_base/cpp_std`.
    StdBridge { crate_type: &'static str },
    /// Architecture SIMD intrinsics (SSE/AVX/NEON) handled by portable/arch helpers.
    SimdBoundary { family: &'static str },
    /// Runtime JIT emitter or inline assembly module (e.g. dynarmic, xbyak, oaknut).
    JitBoundary { lib: &'static str },
    /// Third-party external library mapped to a Rust crate or native FFI boundary.
    ExternalLib { lib: &'static str, rust_hint: &'static str },
}

pub(crate) const JIT_LIBS: [&str; 4] = ["dynarmic", "xbyak", "oaknut", "biscuit"];
const EXTERNAL_MAP: [(&str, &str); 12] = [
    ("boost", "std / specialized Rust crates"),
    ("fmt", "std::fmt / format!"),
    ("zstd", "zstd crate"),
    ("xxhash", "twox-hash crate"),
    ("glslang", "naga / native FFI"),
    ("spirv-tools", "rspirv / native FFI"),
    ("teakra", "native FFI or dedicated Rust DSP crate"),
    ("libressl", "rustls / ring / openssl"),
    ("cryptopp", "RustCrypto crates"),
    ("json", "serde_json"),
    ("qt", "native UI / winit / egui"),
    ("sdl2", "winit / cpal / sdl2"),
];

/// Classifies a source file path (relative or absolute) into its porting boundary.
pub fn classify_path(path: &Path) -> Boundary {
    let norm = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let norm = format!("/{norm}");
    // The emulator owns the ARM interface. The actual JIT library stays native.
    if norm.contains("/src/core/arm/dynarmic/") && !["externals", "third_party", "submodules", "own-libraries", "vendor"]
        .iter().any(|dir| norm.contains(&format!("/{dir}/"))) {
        return Boundary::Translate;
    }
    for jit in JIT_LIBS {
        if norm.contains(&format!("/externals/{jit}/")) || norm.contains(&format!("/{jit}/")) {
            return Boundary::JitBoundary { lib: jit };
        }
    }
    for (lib, hint) in EXTERNAL_MAP {
        if norm.contains(&format!("/externals/{lib}/")) || norm.contains(&format!("/third_party/{lib}/")) {
            return Boundary::ExternalLib { lib, rust_hint: hint };
        }
    }
    if norm.contains("/externals/") || norm.contains("/third_party/") || norm.contains("/submodules/") {
        return Boundary::ExternalLib { lib: "external", rust_hint: "native FFI or Rust crate" };
    }
    Boundary::Translate
}

/// Classifies a C++ type/symbol string (STL bridges, SIMD intrinsics, etc.).
pub fn classify_symbol(sym: &str) -> Boundary {
    let s = sym.trim();
    if s.starts_with("_mm_") || s.starts_with("_mm256_") || s.starts_with("_mm512_") || s.starts_with("__m128") || s.starts_with("__m256") {
        return Boundary::SimdBoundary { family: "x86-simd" };
    }
    if s.starts_with("vld1") || s.starts_with("vst1") || s.starts_with("vadd") || s.starts_with("vmul") {
        return Boundary::SimdBoundary { family: "arm-neon" };
    }
    if s.starts_with("std::vector") {
        return Boundary::StdBridge { crate_type: "cpp_std::CppVec" };
    }
    if s.starts_with("std::basic_string") || s.starts_with("std::string_view") || s == "std::string" {
        return Boundary::StdBridge { crate_type: "cpp_std::CppString" };
    }
    if s.starts_with("std::optional") {
        return Boundary::StdBridge { crate_type: "cpp_std::CppOptional" };
    }
    if s.starts_with("std::unique_ptr") {
        return Boundary::StdBridge { crate_type: "cpp_std::CppUniquePtr" };
    }
    if s.starts_with("std::shared_ptr") {
        return Boundary::StdBridge { crate_type: "cpp_std::CppSharedPtr" };
    }
    if s.starts_with("std::map") || s.starts_with("std::unordered_map") {
        return Boundary::StdBridge { crate_type: "cpp_std::CppMap" };
    }
    if s.starts_with("std::atomic") {
        return Boundary::StdBridge { crate_type: "cpp_std::CppAtomic*" };
    }
    if s.starts_with("std::mutex") {
        return Boundary::StdBridge { crate_type: "cpp_std::CppMutex" };
    }
    Boundary::Translate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_arm64_adapter_is_project_code() {
        for path in [r"src\core\arm\dynarmic\arm_dynarmic.cpp", "src/core/arm/dynarmic/arm_dynarmic.h"] {
            assert_eq!(classify_path(Path::new(path)), Boundary::Translate);
        }
        for path in ["externals/dynarmic/src/a.cpp", "own-libraries/dynarmic/a.cpp", "vendor/src/core/arm/dynarmic/a.cpp"] {
            assert!(matches!(classify_path(Path::new(path)), Boundary::JitBoundary { .. }));
        }
    }

    #[test]
    fn classifies_jit_externals_simd_and_stl() {
        assert_eq!(classify_path(Path::new("azahar/externals/dynarmic/src/a32.cpp")), Boundary::JitBoundary { lib: "dynarmic" });
        assert_eq!(classify_path(Path::new("azahar/externals/boost/boost/any.hpp")), Boundary::ExternalLib { lib: "boost", rust_hint: "std / specialized Rust crates" });
        assert_eq!(classify_path(Path::new("azahar/src/common/bit_field.h")), Boundary::Translate);
        assert_eq!(classify_symbol("_mm_add_epi32"), Boundary::SimdBoundary { family: "x86-simd" });
        assert_eq!(classify_symbol("std::vector<int>"), Boundary::StdBridge { crate_type: "cpp_std::CppVec" });
        assert_eq!(classify_symbol("std::unique_ptr<Core>"), Boundary::StdBridge { crate_type: "cpp_std::CppUniquePtr" });
    }
}
