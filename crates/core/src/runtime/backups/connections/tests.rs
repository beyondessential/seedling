use super::*;

#[test]
fn numbers_that_follow_each_other_are_held_as_one_run() {
    let mut held = Held::new();
    for id in [1, 2, 3, 7, 9, 10] {
        hold(&mut held, id);
    }
    assert_eq!(held, [(1, 3), (7, 7), (9, 10)]);
}
