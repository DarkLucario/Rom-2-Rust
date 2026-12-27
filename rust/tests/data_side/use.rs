use toy_game::c_data;
#[repr(C)] struct Item { name: *const u8, price: u16, call: usize, icon: *const u8, kind: i32 }
#[test] fn reads() { unsafe {
    let items = c_data::find("gItems").unwrap() as *const Item;
    assert_eq!((*items.add(1)).price, 1200);
    assert_eq!(std::slice::from_raw_parts((*items).name, 7), b"Potion\0");
    assert_eq!(*(*items).icon, 2);
    assert_eq!(*c_data::find("sUnused").unwrap(), 9);
    assert_eq!(*(c_data::find("src_heal_c:sRates").unwrap() as *const i32), 1);
    assert_eq!(*(c_data::find("src_other_c:sRates").unwrap() as *const i32), 3);
    assert_eq!(c_data::missing(), ["Heal", "sRoom"]);
    // A restart of the console: what the program changed is as at the start, pointers too, at the same address.
    let (counter, items) = (c_data::find("gCounter").unwrap() as *mut i32, c_data::find("gItems").unwrap() as *mut Item);
    let was = (*items).name;
    (*counter, (*items).name, (*items).price) = (77, std::ptr::null(), 1);
    c_data::again();
    assert_eq!((*counter, (*items).name, (*items).price), (5, was, 300));
} }
