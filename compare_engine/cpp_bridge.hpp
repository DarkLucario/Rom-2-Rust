// C-ABI serialization helpers paired with console_base/cpp_std::CppBufView.
#pragma once
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

struct CppBufView {
    const uint8_t* ptr;
    size_t len;
};

inline CppBufView rom2rust_view_str(const std::string& s) {
    return CppBufView{ reinterpret_cast<const uint8_t*>(s.data()), s.size() };
}

template <typename T>
inline CppBufView rom2rust_view_vec(const std::vector<T>& v) {
    return CppBufView{ reinterpret_cast<const uint8_t*>(v.data()), v.size() * sizeof(T) };
}

inline void rom2rust_copy_str(const std::string& s, char* out_buf, int32_t out_cap) {
    if (!out_buf || out_cap <= 0) return;
    size_t n = s.size() < static_cast<size_t>(out_cap - 1) ? s.size() : static_cast<size_t>(out_cap - 1);
    std::memcpy(out_buf, s.data(), n);
    out_buf[n] = '\0';
}
