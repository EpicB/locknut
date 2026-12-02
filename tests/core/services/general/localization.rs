use super::*;

#[tokio::test]
async fn a_mocked_catalogue_read_sees_the_validated_code_in_its_predicate() {
    let mut localization = MockILocalizationService::new();
    localization
        .expect_resources()
        .withf(|code| code.as_str() == "pt-br")
        .times(1)
        .returning(|_code| Ok(BTreeMap::new()));

    let code = LanguageCode::parse("PT-br").expect("a valid language tag");
    let served = localization.resources(&code).await;

    assert!(
        served.is_ok(),
        "the mocked catalogue read answered: {served:?}"
    );
}
