use crate::schema::readers;
use diesel::prelude::*;

/// Rename a field and the IDE marks it: the table has no such column.
#[derive(Debug, Queryable, Selectable)]
#[diesel(table_name = readers, check_for_backend(diesel::sqlite::Sqlite))]
pub struct Reader {
    #[allow(dead_code)]
    pub id: i32,
    pub name: String,
    #[diesel(column_name = type_)]
    pub kind: Option<String>,
}

#[derive(Insertable)]
#[diesel(table_name = readers)]
pub struct NewReader<'a> {
    pub name: &'a str,
    #[diesel(column_name = type_)]
    pub kind: Option<&'a str>,
}
