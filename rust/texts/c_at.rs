/// Item `i` of a list as C finds it: also past the end, where Rust would stop.
pub unsafe fn c_at<T, const N: usize>(list: *const [T; N], i: usize) -> *mut T { (list as *mut T).wrapping_add(i) }