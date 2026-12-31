// @generated automatically by Diesel CLI.

diesel::table! {
    readers (id) {
        id -> Integer,
        name -> Text,
        #[sql_name = "type"]
        type_ -> Nullable<Text>,
    }
}
