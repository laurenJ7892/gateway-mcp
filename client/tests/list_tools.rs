mod common;

#[tokio::test]
async fn lists_count_words_and_most_common_word() {
    let names = gateway_client::list_tool_names(&common::build_gateway())
        .await
        .expect("tools/list");
    assert_eq!(
        names,
        vec!["count_words".to_string(), "most_common_word".to_string()]
    );
}

#[tokio::test]
async fn count_words_returns_three_for_one_two_three() {
    let result = gateway_client::count_words(&common::build_gateway(), "one two three")
        .await
        .expect("count_words");
    let value: serde_json::Value = serde_json::from_str(&result).expect("word count json");
    assert_eq!(value, serde_json::json!({"count": 3}));
}
