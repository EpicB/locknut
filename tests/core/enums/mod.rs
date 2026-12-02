use sea_orm::ActiveEnum;

use super::*;

#[test]
fn each_role_maps_to_its_fixed_discriminant() {
    assert_eq!(UserRole::User.to_value(), 1);
    assert_eq!(UserRole::Admin.to_value(), 2);
}

#[test]
fn a_stored_discriminant_parses_back_to_its_role() {
    assert_eq!(UserRole::try_from_value(&1).unwrap(), UserRole::User);
    assert_eq!(UserRole::try_from_value(&2).unwrap(), UserRole::Admin);
}

#[test]
fn a_zero_discriminant_is_not_a_role() {
    assert!(UserRole::try_from_value(&0).is_err());
}

#[test]
fn an_unmapped_discriminant_is_rejected() {
    assert!(UserRole::try_from_value(&99).is_err());
}

#[test]
fn each_outbox_kind_maps_to_its_fixed_discriminant() {
    assert_eq!(OutboxKind::PasswordChanged.to_value(), 1);
}

#[test]
fn a_stored_discriminant_parses_back_to_its_outbox_kind() {
    assert_eq!(
        OutboxKind::try_from_value(&1).unwrap(),
        OutboxKind::PasswordChanged
    );
}

#[test]
fn a_zero_discriminant_is_not_an_outbox_kind() {
    assert!(OutboxKind::try_from_value(&0).is_err());
}

#[test]
fn an_unmapped_outbox_kind_discriminant_is_rejected() {
    assert!(OutboxKind::try_from_value(&2).is_err());
    assert!(OutboxKind::try_from_value(&99).is_err());
}
