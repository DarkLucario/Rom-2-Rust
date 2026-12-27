//! Numbers in files. Outside of the data there is nothing, as in Python's slices.

pub fn cut(data: &[u8], from: usize, to: usize) -> &[u8] {
    let to = to.min(data.len());
    &data[from.min(to)..to]
}

fn whole<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..at.checked_add(N)?)?.try_into().ok()
}

pub fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    whole(data, at).map(u16::from_le_bytes)
}

pub fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    whole(data, at).map(u32::from_le_bytes)
}

pub fn u32_be(data: &[u8], at: usize) -> Option<u32> {
    whole(data, at).map(u32::from_be_bytes)
}

/// A row of them.
pub fn u32s<const N: usize>(data: &[u8], at: usize) -> Option<[u32; N]> {
    let mut out = [0; N];
    for (i, x) in out.iter_mut().enumerate() {
        *x = u32_at(data, at + i * 4)?;
    }
    Some(out)
}

/// All of it. A single last byte is left out.
pub fn halves(data: &[u8]) -> Vec<u16> {
    data.as_chunks::<2>().0.iter().map(|x| u16::from_le_bytes(*x)).collect()
}

/// The same, without what does not fill a last word: a program's code.
pub fn code(data: &[u8]) -> Vec<u16> {
    halves(&data[..data.len() & !3])
}

pub fn words(data: &[u8]) -> Vec<u32> {
    data.as_chunks::<4>().0.iter().map(|x| u32::from_le_bytes(*x)).collect()
}

/// What Python's struct says when a file ends too early.
pub fn short(size: usize) -> String {
    format!("unpack requires a buffer of {size} bytes")
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
