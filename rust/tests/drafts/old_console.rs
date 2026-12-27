use port::c_calls::{from_32, to_32};
#[test] fn the_full_address_comes_back() {
    let all: Vec<Box<[u8; 5000]>> = (0..50).map(|_| Box::new([7; 5000])).collect();
    let low: Vec<u32> = all.iter().map(|x| to_32(x.as_ptr())).collect();
    for (x, v) in all.iter().zip(&low) {
        assert_eq!(from_32::<u8>(*v as usize) as *const u8, x.as_ptr());
        assert_eq!(from_32::<u8>(*v as i32 as usize) as *const u8, x.as_ptr());
        assert_eq!(from_32::<u8>(*v as usize + 4500) as *const u8, x.as_ptr().wrapping_add(4500));
    }
    for v in &low { assert!(*v >= 0x1000_0000, "could be the number of a script or a song"); }
    let mut apart = low.clone(); apart.sort(); apart.dedup(); assert_eq!(apart.len(), low.len());
    assert!(from_32::<u8>(0).is_null());
    assert!(all[0].as_ptr() as usize > u32::MAX as usize);
}
