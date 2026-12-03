#[cfg(test)]
mod tests {
    use heck::ToSnakeCase;
    use sea_query::{Iden, IdenStatic, Query, SqliteQueryBuilder, enum_def};

    #[derive(Iden)]
    enum CaféHistory {
        Table,
        HTTPResponse2,
        CaféDate,
        #[iden = "Résumé"]
        Body,
    }

    #[derive(Clone, Copy, IdenStatic)]
    enum CaféStatic {
        Table,
        CaféKey,
    }

    #[allow(dead_code)]
    #[enum_def]
    struct CaféEvents {
        café_value: i64,
        http_status: i64,
    }

    #[test]
    fn derives_keep_ascii_word_boundaries_and_explicit_names() {
        assert_eq!("CaféDate".to_snake_case(), "café_date");
        assert_eq!(Iden::unquoted(&CaféHistory::Table), "caf_history");
        assert_eq!(
            Iden::unquoted(&CaféHistory::HTTPResponse2),
            "http_response2"
        );
        assert_eq!(Iden::unquoted(&CaféHistory::CaféDate), "caf_date");
        assert_eq!(Iden::unquoted(&CaféHistory::Body), "Résumé");
        assert_eq!(IdenStatic::as_str(&CaféStatic::Table), "caf_static");
        assert_eq!(IdenStatic::as_str(&CaféStatic::CaféKey), "caf_key");
        assert_eq!(IdenStatic::as_str(&CaféEventsIden::CafValue), "café_value");
        assert_eq!(
            IdenStatic::as_str(&CaféEventsIden::HttpStatus),
            "http_status"
        );
        assert_eq!(IdenStatic::as_str(&CaféEventsIden::Table), "caf_events");
    }

    #[test]
    fn generated_sql_preserves_the_exact_table_and_column_names() {
        assert_eq!(
            Query::select()
                .column(CaféHistory::CaféDate)
                .column(CaféHistory::Body)
                .from(CaféHistory::Table)
                .to_string(SqliteQueryBuilder),
            r#"SELECT "caf_date", "Résumé" FROM "caf_history""#,
        );
    }
}
