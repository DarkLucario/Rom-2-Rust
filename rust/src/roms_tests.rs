//! Functions that nobody calls: only tables of a C++ compiler lead to them.
use super::*;
use crate::made::{halves, put, words};

const START: u32 = 0x08000000;
/// push {lr}; bl to its own start; pop {pc}. Such a function is found anyway.
const CALLS: [u16; 4] = [0xB500, 0xF7FF, 0xFFFD, 0xBD00];

/// Each number counts from the start of its table.
fn table(own: u32, to: &[u32]) -> Vec<u8> {
    words(&to.iter().map(|t| (t + 1).wrapping_sub(own)).collect::<Vec<_>>())
}

fn starts(at: &[u32]) -> BTreeSet<Start> {
    at.iter().map(|t| ("-".into(), START + t, 'T')).collect()
}

fn found(data: &[u8], called: &BTreeSet<Start>) -> BTreeSet<u32> {
    offset_tables(data, START, called).iter().map(|x| x.1).collect()
}

#[test]
fn tables_that_hold_distances() {
    let mut code = halves(&[CALLS; 4].concat());
    let first = 0x200 + code.len() as u32;
    code.extend((0..8).flat_map(|n| halves(&[0x2000 + n, 0x3001, 0x4770, 0]))); // nobody calls these: mov r0,#n; add r0,#1; bx lr
    let at: Vec<u32> = (0..8).map(|n| first + 8 * n).collect();
    let mut data = vec![0; 0x1000];
    put(&mut data, 0x200, &code);
    put(&mut data, 0x300, &words(&[START + 0x800, START + 0x810]));
    put(&mut data, 0x800, &[table(0x800, &at[..4]), table(0x810, &at[4..])].concat());
    put(&mut data, 0x900, &words(&[1, 3, 5, 7, 0x41, 0x43, 0x45, 0x47])); // only numbers
    let called = arm_functions(&[("-", START, &data)], &|_| vec!["-".into()]);
    assert_eq!(found(&data, &called), at.iter().map(|t| START + t).collect());
}

#[test]
fn a_table_with_one_function_beside_another_table() {
    // A real game has nine of these. The same number alone somewhere else is no table.
    let at = [0x200, 0x208, 0x210];
    let mut data = vec![0; 0x1000];
    put(&mut data, 0x200, &halves(&[&[CALLS; 3].concat()[..], &[0x4770, 0, 0x4770, 0]].concat()));
    put(&mut data, 0x300, &words(&[0x800, 0x80C, 0x810, 0x900, 0x904].map(|x| START + x)));
    put(&mut data, 0x800, &[table(0x800, &at), table(0x80C, &[0x218])].concat());
    put(&mut data, 0x900, &table(0x900, &[0x21C]));
    let found = found(&data, &starts(&at));
    assert!(found.contains(&(START + 0x218)) && !found.contains(&(START + 0x21C)), "{found:x?}");
}

#[test]
fn a_function_of_a_table_after_a_loop_and_a_filler() {
    // Three known functions, and one that starts after `b` to its own start and two empty bytes. What stands far before it looks like the load of a constant there.
    let at = [0x200, 0x208, 0x210, 0x220];
    let mut data = vec![0; 0x1000];
    put(&mut data, 0x200, &halves(&[&[CALLS; 3].concat()[..], &[0x4801, 0x46C0, 0xE7FC, 0, 0x6881, 0x3101, 0x4770, 0]].concat()));
    put(&mut data, 0x300, &words(&[START + 0x800]));
    put(&mut data, 0x800, &table(0x800, &at));
    assert!(found(&data, &starts(&at[..3])).contains(&(START + 0x220)));
}

#[test]
fn adapters_of_classes_with_several_parents() {
    let mut data = vec![0; 0x400];
    put(&mut data, 0x100, &words(&[0xE59FC008, 0xE2400008, 0xE08FC00C, 0xE12FFF1C, 0x200 + 1 - 0x110]));
    assert_eq!(adapters(&data, START), [("-".into(), START + 0x100, 'A'), ("-".into(), START + 0x200, 'T')].into_iter().collect());
}

#[test]
fn data_begins_some_way_after_the_last_function() {
    let mut all = starts(&[0x100, 0x1C342C]);
    all.insert(("iwram_code".into(), 0x03000100, 'A')); // code in RAM says nothing about the cartridge
    assert_eq!(code_end(&all, START, 0x1000000), Some(START + 0x1F0000));
    assert_eq!(code_end(&all, START, 0x1D0000), None); // nothing behind it
    assert_eq!(code_end(&starts(&[]), START, 0x1000000), None);
}

#[test]
fn large_interior_gaps_become_data_without_splitting_small_ones() {
    let mut all = starts(&[0x1000, 0x80000, 0x756900]);
    all.insert(("iwram_code".into(), 0x03000100, 'A'));
    assert_eq!(data_gaps(&all, START, 0x800000), vec![(START + 0x0A0000, START + 0x730000)]);
    let close = starts(&[0x1000, 0x60000]);
    assert!(data_gaps(&close, START, 0x800000).is_empty());
}

#[test]
fn copied_arm_interrupt_entry_requires_both_status_register_writes() {
    let mut part = Part {
        name: "copy".into(), at: 0x0300_4000, shared: false, access: "rwx",
        body: words(&[0xe14f_2000, 0xe129_f001, 0xe129_f002]),
    };
    let starts = |p: &Part| starts_in_ram(&[], std::slice::from_ref(p), &BTreeSet::new());
    assert!(starts(&part).contains(&(part.name.clone(), part.at, 'A')));
    part.body.truncate(8);
    assert!(starts(&part).is_empty());
}
