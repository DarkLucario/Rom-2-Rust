mod c_types; mod c_globals;
fn main() { unsafe {
    let list = c_globals::LIST.get() as *mut [u64; 12];
    let others: Vec<Box<[u8; 8192]>> = (0..64).map(|_| Box::new([7; 8192])).collect();
    assert_eq!(*list.add(255), [0; 12]);
    for i in 0..256 { *list.add(i) = [u64::MAX; 12]; }
    *c_globals::ONE.get() = 3;
    assert!(others.iter().all(|x| x.iter().all(|b| *b == 7)));
    c_globals::fresh();
    assert!((0..256).all(|i| *list.add(i) == [0; 12]) && *c_globals::ONE.get() == 0);
} }
