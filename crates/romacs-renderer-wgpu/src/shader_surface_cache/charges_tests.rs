use super::SurfaceCharges;

#[test]
fn nothing_goes_while_the_media_fit() {
    let mut charges = SurfaceCharges::default();
    charges.charge(1, 40, true);
    charges.charge(2, 60, true);
    assert_eq!(charges.total(), 100);
    assert_eq!(charges.victim(0, 100, 2), None);
}

#[test]
fn the_oldest_recreatable_surface_goes_and_never_the_new_one() {
    let mut charges = SurfaceCharges::default();
    charges.charge(10, 30, true);
    charges.charge(11, 30, true);
    charges.charge(12, 30, true);
    // 90 over 50: the oldest goes first, then the next, then none.
    assert_eq!(charges.victim(0, 50, 12), Some(10));
    charges.uncharge(10);
    assert_eq!(charges.victim(0, 50, 12), Some(11));
    charges.uncharge(11);
    assert_eq!(charges.victim(0, 50, 12), None);
}

#[test]
fn a_surface_bigger_than_the_budget_evicts_the_rest_but_not_itself() {
    let mut charges = SurfaceCharges::default();
    charges.charge(1, 30, true);
    charges.charge(2, 150, true);
    assert_eq!(charges.victim(0, 100, 2), Some(1));
    charges.uncharge(1);
    assert_eq!(charges.victim(0, 100, 2), None);
}

#[test]
fn a_shortfall_the_images_cover_evicts_no_surface() {
    let mut charges = SurfaceCharges::default();
    charges.charge(1, 40, true);
    charges.charge(2, 40, true);
    // 50 image bytes + 80 over 100: the images alone cover the 30.
    assert_eq!(charges.victim(50, 100, 2), None);
    // 20 image bytes + 80 over 70: they leave 10 of the 30 uncovered.
    assert_eq!(charges.victim(20, 70, 2), Some(1));
}

#[test]
fn an_older_surface_that_cannot_go_still_covers_the_shortfall() {
    let mut charges = SurfaceCharges::default();
    charges.charge(1, 40, false);
    charges.charge(2, 40, true);
    charges.charge(3, 40, true);
    // 120 over 100: the kept surface's 40 bytes cover the 20, so none goes.
    assert_eq!(charges.victim(0, 100, 3), None);
    // 120 over 70: 40 do not cover 50, so the next oldest goes.
    assert_eq!(charges.victim(0, 70, 3), Some(2));
}

#[test]
fn a_touch_makes_a_surface_the_newest() {
    let mut charges = SurfaceCharges::default();
    charges.charge(1, 40, true);
    charges.charge(2, 40, true);
    charges.charge(3, 40, true);
    charges.touch(1);
    assert_eq!(charges.victim(0, 100, 3), Some(2));
}

#[test]
fn a_recharge_replaces_the_bytes_and_keeps_one_entry() {
    let mut charges = SurfaceCharges::default();
    charges.charge(1, 40, true);
    charges.charge(1, 70, true);
    assert_eq!(charges.total(), 70);
    charges.uncharge(1);
    assert_eq!(charges.total(), 0);
    assert!(!charges.is_recreatable(1));
}

#[test]
fn touching_or_uncharging_an_uncharged_surface_changes_nothing() {
    let mut charges = SurfaceCharges::default();
    charges.touch(7);
    charges.uncharge(7);
    assert_eq!(charges.total(), 0);
    assert_eq!(charges.victim(0, 0, 0), None);
}
