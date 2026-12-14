//! Full-schema diff and dialect-aware migration DDL generator.
//!
//! Security invariant: this module is strictly pure and read-only — it NEVER executes SQL.
//! Destructive statements (`DROP TABLE`, `DROP COLUMN`, `DROP INDEX`, `DROP CONSTRAINT`) are
//! always flagged with `destructive: true` and omitted from `combined_sql` unless
//! `SchemaDiffOptions::include_destructive` is explicitly `true`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::ddl::DiffChangeKind;
use crate::driver::{
    ColumnMeta, ForeignKeyMeta, IndexMeta, RelationalSchema, SqlDialect, TableMeta,
};
use crate::lexer::{format_sql_literal, quote_sql_identifier};

/// Full relational schema snapshot alias (matches `RelationalDriver::introspect_schema`).
pub type SchemaSnapshot = RelationalSchema;

/// Options controlling migration SQL generation in [`diff_schemas`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDiffOptions {
    /// When `false` (the default), destructive `DROP TABLE` / `DROP COLUMN` / `DROP INDEX` /
    /// `DROP CONSTRAINT` statements are still reported in `items` with `destructive: true` and
    /// their `migration_sql` preview, but are omitted from `combined_sql`.
    #[serde(default)]
    pub include_destructive: bool,
}

/// Kind of relational schema object described by a [`SchemaDiffItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaDiffObjectKind {
    Table,
    Column,
    PrimaryKey,
    Index,
    ForeignKey,
}

/// A single structured schema difference with its individual DDL migration preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDiffItem {
    pub object_kind: SchemaDiffObjectKind,
    pub change: DiffChangeKind,
    pub namespace: String,
    pub table_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_name: Option<String>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_definition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_definition: Option<String>,
    pub destructive: bool,
    pub migration_sql: String,
}

/// Aggregate counters summarizing a [`SchemaDiffReport`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDiffSummary {
    pub tables_added: usize,
    pub tables_removed: usize,
    pub tables_modified: usize,
    pub columns_added: usize,
    pub columns_removed: usize,
    pub columns_modified: usize,
    pub indexes_changed: usize,
    pub foreign_keys_changed: usize,
    pub destructive_count: usize,
}

/// Full structured diff report comparing `source` (desired/reference) against `target` (to migrate).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDiffReport {
    pub dialect: SqlDialect,
    pub summary: SchemaDiffSummary,
    pub items: Vec<SchemaDiffItem>,
    pub combined_sql: String,
    pub warnings: Vec<String>,
}

/// Compare `source` (desired/reference schema) against `target` (schema to migrate) across all
/// namespaces, tables, columns, primary keys, indexes, and foreign keys, generating clean,
/// properly quoted dialect-aware DDL.
pub fn diff_schemas(
    source: &SchemaSnapshot,
    target: &SchemaSnapshot,
    dialect: SqlDialect,
    options: &SchemaDiffOptions,
) -> SchemaDiffReport {
    let source_tables = index_snapshot_tables(source);
    let target_tables = index_snapshot_tables(target);

    let mut summary = SchemaDiffSummary::default();
    let mut items: Vec<SchemaDiffItem> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // Execution-phase buckets for safe topological ordering in `combined_sql`.
    let mut phase_drop_fks: Vec<String> = Vec::new();
    let mut phase_drop_indexes: Vec<String> = Vec::new();
    let mut phase_create_tables: Vec<String> = Vec::new();
    let mut phase_alter_tables: Vec<String> = Vec::new();
    let mut phase_create_indexes: Vec<String> = Vec::new();
    let mut phase_add_fks: Vec<String> = Vec::new();
    let mut phase_drop_tables: Vec<String> = Vec::new();
    let mut destructive_omitted: usize = 0;

    let mut record_item = |phase: u8, item: SchemaDiffItem| {
        if item.destructive {
            summary.destructive_count = summary.destructive_count.saturating_add(1);
        }
        let include_in_combined = !item.destructive || options.include_destructive;
        if include_in_combined {
            let trimmed = item.migration_sql.trim();
            if !trimmed.is_empty() {
                match phase {
                    0 => phase_drop_fks.push(trimmed.to_string()),
                    1 => phase_drop_indexes.push(trimmed.to_string()),
                    2 => phase_create_tables.push(trimmed.to_string()),
                    3 => phase_alter_tables.push(trimmed.to_string()),
                    4 => phase_create_indexes.push(trimmed.to_string()),
                    5 => phase_add_fks.push(trimmed.to_string()),
                    _ => phase_drop_tables.push(trimmed.to_string()),
                }
            }
        } else {
            destructive_omitted = destructive_omitted.saturating_add(1);
        }
        items.push(item);
    };

    // 1. Tables present in `source` (desired): either newly added or compared against `target`.
    for (key, (src_ns, src_table)) in &source_tables {
        match target_tables.get(key) {
            None => {
                summary.tables_added = summary.tables_added.saturating_add(1);
                let sql = build_added_table_sql(src_ns, src_table, dialect, &mut warnings);
                let is_view = is_view_kind(&src_table.kind);
                let detail = if is_view {
                    format!(
                        "View `{}` exists in source but is missing in target ({} column(s))",
                        display_qualified(src_ns, &src_table.name),
                        src_table.columns.len()
                    )
                } else {
                    format!(
                        "Table `{}` will be created with {} column(s)",
                        display_qualified(src_ns, &src_table.name),
                        src_table.columns.len()
                    )
                };
                record_item(
                    2,
                    SchemaDiffItem {
                        object_kind: SchemaDiffObjectKind::Table,
                        change: DiffChangeKind::Added,
                        namespace: (*src_ns).to_string(),
                        table_name: src_table.name.clone(),
                        object_name: None,
                        detail,
                        source_definition: Some(summarize_table(src_table)),
                        target_definition: None,
                        destructive: false,
                        migration_sql: sql,
                    },
                );
                // Defer foreign keys on newly added tables to Phase 5 (`phase_add_fks`) for
                // dialects that support `ALTER TABLE ... ADD CONSTRAINT ... FOREIGN KEY` so
                // alphabetical table creation order (e.g. `accounts` -> `users`) never fails.
                if !is_view
                    && !src_table.foreign_keys.is_empty()
                    && !matches!(
                        dialect,
                        SqlDialect::Sqlite
                            | SqlDialect::DuckDb
                            | SqlDialect::ClickHouse
                            | SqlDialect::Cql
                            | SqlDialect::Athena
                            | SqlDialect::BigQuery
                    )
                {
                    let qual_table = format_qualified_table(src_ns, &src_table.name, dialect);
                    for fk in &src_table.foreign_keys {
                        if fk.columns.is_empty() || fk.referenced_columns.is_empty() {
                            continue;
                        }
                        let fk_sql = build_add_fk_sql(&qual_table, fk, dialect, &mut warnings);
                        record_item(
                            5,
                            SchemaDiffItem {
                                object_kind: SchemaDiffObjectKind::ForeignKey,
                                change: DiffChangeKind::Added,
                                namespace: (*src_ns).to_string(),
                                table_name: src_table.name.clone(),
                                object_name: Some(fk.name.clone()),
                                detail: format!(
                                    "Add foreign key `{}` on newly created table `{}` ({})",
                                    fk.name,
                                    display_qualified(src_ns, &src_table.name),
                                    summarize_fk(fk)
                                ),
                                source_definition: Some(summarize_fk(fk)),
                                target_definition: None,
                                destructive: false,
                                migration_sql: fk_sql,
                            },
                        );
                    }
                }
            }
            Some((_tgt_ns, tgt_table)) => {
                let mut table_changed = false;
                let qual_table = format_qualified_table(src_ns, &src_table.name, dialect);

                // 1a. Compare columns (desired = src_table, current = tgt_table).
                let src_cols: BTreeMap<String, &ColumnMeta> = src_table
                    .columns
                    .iter()
                    .map(|c| (c.name.trim().to_ascii_lowercase(), c))
                    .collect();
                let tgt_cols: BTreeMap<String, &ColumnMeta> = tgt_table
                    .columns
                    .iter()
                    .map(|c| (c.name.trim().to_ascii_lowercase(), c))
                    .collect();

                for s_col in &src_table.columns {
                    let col_key = s_col.name.trim().to_ascii_lowercase();
                    match tgt_cols.get(&col_key) {
                        None => {
                            table_changed = true;
                            summary.columns_added = summary.columns_added.saturating_add(1);
                            let sql =
                                build_add_column_sql(&qual_table, s_col, dialect, &mut warnings);
                            if s_col.is_primary_key {
                                warnings.push(format!(
                                    "Added column `{}.{}` is marked PRIMARY KEY in source; verify primary key migration manually.",
                                    src_table.name, s_col.name
                                ));
                            }
                            record_item(
                                3,
                                SchemaDiffItem {
                                    object_kind: SchemaDiffObjectKind::Column,
                                    change: DiffChangeKind::Added,
                                    namespace: (*src_ns).to_string(),
                                    table_name: src_table.name.clone(),
                                    object_name: Some(s_col.name.clone()),
                                    detail: format!(
                                        "Add column `{}` ({})",
                                        s_col.name,
                                        summarize_column(s_col)
                                    ),
                                    source_definition: Some(summarize_column(s_col)),
                                    target_definition: None,
                                    destructive: false,
                                    migration_sql: sql,
                                },
                            );
                        }
                        Some(t_col) => {
                            let type_changed = normalize_type_for_cmp(&s_col.data_type)
                                != normalize_type_for_cmp(&t_col.data_type);
                            let null_changed = s_col.nullable != t_col.nullable;
                            let default_changed =
                                normalize_default_for_cmp(s_col.default_expr.as_deref())
                                    != normalize_default_for_cmp(t_col.default_expr.as_deref());

                            if type_changed || null_changed || default_changed {
                                table_changed = true;
                                summary.columns_modified =
                                    summary.columns_modified.saturating_add(1);

                                let mut reasons = Vec::new();
                                if type_changed {
                                    reasons.push(format!(
                                        "type `{}` -> `{}`",
                                        t_col.data_type.trim(),
                                        s_col.data_type.trim()
                                    ));
                                }
                                if null_changed {
                                    reasons.push(format!(
                                        "nullability {} -> {}",
                                        if t_col.nullable { "NULL" } else { "NOT NULL" },
                                        if s_col.nullable { "NULL" } else { "NOT NULL" }
                                    ));
                                }
                                if default_changed {
                                    reasons.push(format!(
                                        "default {} -> {}",
                                        t_col.default_expr.as_deref().unwrap_or("NONE"),
                                        s_col.default_expr.as_deref().unwrap_or("NONE")
                                    ));
                                }

                                let sql = build_modify_column_sql(
                                    &qual_table,
                                    s_col,
                                    type_changed,
                                    null_changed,
                                    default_changed,
                                    dialect,
                                    &mut warnings,
                                );

                                record_item(
                                    3,
                                    SchemaDiffItem {
                                        object_kind: SchemaDiffObjectKind::Column,
                                        change: DiffChangeKind::Modified,
                                        namespace: (*src_ns).to_string(),
                                        table_name: src_table.name.clone(),
                                        object_name: Some(s_col.name.clone()),
                                        detail: format!(
                                            "Modify column `{}`: {}",
                                            s_col.name,
                                            reasons.join(", ")
                                        ),
                                        source_definition: Some(summarize_column(s_col)),
                                        target_definition: Some(summarize_column(t_col)),
                                        destructive: false,
                                        migration_sql: sql,
                                    },
                                );
                            }
                        }
                    }
                }

                // Columns present in `target` only -> DROP COLUMN (destructive).
                for t_col in &tgt_table.columns {
                    let col_key = t_col.name.trim().to_ascii_lowercase();
                    if !src_cols.contains_key(&col_key) {
                        table_changed = true;
                        summary.columns_removed = summary.columns_removed.saturating_add(1);
                        let sql = build_drop_column_sql(&qual_table, &t_col.name, dialect);
                        warnings.push(format!(
                            "Dropping column `{}.{}` permanently deletes stored data in that column.",
                            tgt_table.name, t_col.name
                        ));
                        record_item(
                            3,
                            SchemaDiffItem {
                                object_kind: SchemaDiffObjectKind::Column,
                                change: DiffChangeKind::Removed,
                                namespace: (*src_ns).to_string(),
                                table_name: src_table.name.clone(),
                                object_name: Some(t_col.name.clone()),
                                detail: format!(
                                    "Drop column `{}` ({})",
                                    t_col.name,
                                    summarize_column(t_col)
                                ),
                                source_definition: None,
                                target_definition: Some(summarize_column(t_col)),
                                destructive: true,
                                migration_sql: sql,
                            },
                        );
                    }
                }

                // 1b. Compare primary keys.
                let src_pks: Vec<&str> = src_table
                    .columns
                    .iter()
                    .filter(|c| c.is_primary_key)
                    .map(|c| c.name.as_str())
                    .collect();
                let tgt_pks: Vec<&str> = tgt_table
                    .columns
                    .iter()
                    .filter(|c| c.is_primary_key)
                    .map(|c| c.name.as_str())
                    .collect();
                let pk_same = src_pks.len() == tgt_pks.len()
                    && src_pks
                        .iter()
                        .zip(&tgt_pks)
                        .all(|(a, b)| a.eq_ignore_ascii_case(b));
                if !pk_same {
                    table_changed = true;
                    let src_pk_desc = format!("PRIMARY KEY ({})", src_pks.join(", "));
                    let tgt_pk_desc = format!("PRIMARY KEY ({})", tgt_pks.join(", "));
                    let sql = build_primary_key_change_sql(
                        &qual_table,
                        &src_table.name,
                        &src_pks,
                        &tgt_pks,
                        dialect,
                        &mut warnings,
                    );
                    record_item(
                        3,
                        SchemaDiffItem {
                            object_kind: SchemaDiffObjectKind::PrimaryKey,
                            change: DiffChangeKind::Modified,
                            namespace: (*src_ns).to_string(),
                            table_name: src_table.name.clone(),
                            object_name: Some("PRIMARY KEY".to_string()),
                            detail: format!(
                                "Primary key changed on `{}` from ({}) to ({})",
                                src_table.name,
                                tgt_pks.join(", "),
                                src_pks.join(", ")
                            ),
                            source_definition: Some(src_pk_desc),
                            target_definition: Some(tgt_pk_desc),
                            destructive: false,
                            migration_sql: sql,
                        },
                    );
                }

                // 1c. Compare indexes.
                let src_idxs: BTreeMap<String, &IndexMeta> = src_table
                    .indexes
                    .iter()
                    .map(|i| (i.name.trim().to_ascii_lowercase(), i))
                    .collect();
                let tgt_idxs: BTreeMap<String, &IndexMeta> = tgt_table
                    .indexes
                    .iter()
                    .map(|i| (i.name.trim().to_ascii_lowercase(), i))
                    .collect();

                for s_idx in &src_table.indexes {
                    let idx_key = s_idx.name.trim().to_ascii_lowercase();
                    match tgt_idxs.get(&idx_key) {
                        None => {
                            table_changed = true;
                            summary.indexes_changed = summary.indexes_changed.saturating_add(1);
                            let sql = build_create_index_sql(
                                src_ns,
                                &src_table.name,
                                s_idx,
                                dialect,
                                &mut warnings,
                            );
                            record_item(
                                4,
                                SchemaDiffItem {
                                    object_kind: SchemaDiffObjectKind::Index,
                                    change: DiffChangeKind::Added,
                                    namespace: (*src_ns).to_string(),
                                    table_name: src_table.name.clone(),
                                    object_name: Some(s_idx.name.clone()),
                                    detail: format!(
                                        "Create index `{}` ({})",
                                        s_idx.name,
                                        summarize_index(s_idx)
                                    ),
                                    source_definition: Some(summarize_index(s_idx)),
                                    target_definition: None,
                                    destructive: false,
                                    migration_sql: sql,
                                },
                            );
                        }
                        Some(t_idx) => {
                            let same = s_idx.unique == t_idx.unique
                                && s_idx.columns.len() == t_idx.columns.len()
                                && s_idx
                                    .columns
                                    .iter()
                                    .zip(&t_idx.columns)
                                    .all(|(a, b)| a.eq_ignore_ascii_case(b));
                            if !same {
                                table_changed = true;
                                summary.indexes_changed = summary.indexes_changed.saturating_add(1);
                                let drop_sql = build_drop_index_sql(
                                    src_ns,
                                    &src_table.name,
                                    &t_idx.name,
                                    dialect,
                                    &mut warnings,
                                );
                                let create_sql = build_create_index_sql(
                                    src_ns,
                                    &src_table.name,
                                    s_idx,
                                    dialect,
                                    &mut warnings,
                                );
                                record_item(
                                    4,
                                    SchemaDiffItem {
                                        object_kind: SchemaDiffObjectKind::Index,
                                        change: DiffChangeKind::Modified,
                                        namespace: (*src_ns).to_string(),
                                        table_name: src_table.name.clone(),
                                        object_name: Some(s_idx.name.clone()),
                                        detail: format!(
                                            "Recreate index `{}`: {} -> {}",
                                            s_idx.name,
                                            summarize_index(t_idx),
                                            summarize_index(s_idx)
                                        ),
                                        source_definition: Some(summarize_index(s_idx)),
                                        target_definition: Some(summarize_index(t_idx)),
                                        destructive: false,
                                        migration_sql: format!("{drop_sql}\n{create_sql}"),
                                    },
                                );
                            }
                        }
                    }
                }

                for t_idx in &tgt_table.indexes {
                    let idx_key = t_idx.name.trim().to_ascii_lowercase();
                    if !src_idxs.contains_key(&idx_key) {
                        table_changed = true;
                        summary.indexes_changed = summary.indexes_changed.saturating_add(1);
                        let sql = build_drop_index_sql(
                            src_ns,
                            &tgt_table.name,
                            &t_idx.name,
                            dialect,
                            &mut warnings,
                        );
                        record_item(
                            1,
                            SchemaDiffItem {
                                object_kind: SchemaDiffObjectKind::Index,
                                change: DiffChangeKind::Removed,
                                namespace: (*src_ns).to_string(),
                                table_name: src_table.name.clone(),
                                object_name: Some(t_idx.name.clone()),
                                detail: format!(
                                    "Drop index `{}` ({})",
                                    t_idx.name,
                                    summarize_index(t_idx)
                                ),
                                source_definition: None,
                                target_definition: Some(summarize_index(t_idx)),
                                destructive: true,
                                migration_sql: sql,
                            },
                        );
                    }
                }

                // 1d. Compare foreign keys.
                let src_fks: BTreeMap<String, &ForeignKeyMeta> = src_table
                    .foreign_keys
                    .iter()
                    .map(|fk| (fk.name.trim().to_ascii_lowercase(), fk))
                    .collect();
                let tgt_fks: BTreeMap<String, &ForeignKeyMeta> = tgt_table
                    .foreign_keys
                    .iter()
                    .map(|fk| (fk.name.trim().to_ascii_lowercase(), fk))
                    .collect();

                for s_fk in &src_table.foreign_keys {
                    let fk_key = s_fk.name.trim().to_ascii_lowercase();
                    match tgt_fks.get(&fk_key) {
                        None => {
                            table_changed = true;
                            summary.foreign_keys_changed =
                                summary.foreign_keys_changed.saturating_add(1);
                            let sql = build_add_fk_sql(&qual_table, s_fk, dialect, &mut warnings);
                            record_item(
                                5,
                                SchemaDiffItem {
                                    object_kind: SchemaDiffObjectKind::ForeignKey,
                                    change: DiffChangeKind::Added,
                                    namespace: (*src_ns).to_string(),
                                    table_name: src_table.name.clone(),
                                    object_name: Some(s_fk.name.clone()),
                                    detail: format!(
                                        "Add foreign key `{}` {}",
                                        s_fk.name,
                                        summarize_fk(s_fk)
                                    ),
                                    source_definition: Some(summarize_fk(s_fk)),
                                    target_definition: None,
                                    destructive: false,
                                    migration_sql: sql,
                                },
                            );
                        }
                        Some(t_fk) => {
                            if !fk_equals(s_fk, t_fk) {
                                table_changed = true;
                                summary.foreign_keys_changed =
                                    summary.foreign_keys_changed.saturating_add(1);
                                let drop_sql =
                                    build_drop_fk_sql(&qual_table, t_fk, dialect, &mut warnings);
                                let add_sql =
                                    build_add_fk_sql(&qual_table, s_fk, dialect, &mut warnings);
                                record_item(
                                    5,
                                    SchemaDiffItem {
                                        object_kind: SchemaDiffObjectKind::ForeignKey,
                                        change: DiffChangeKind::Modified,
                                        namespace: (*src_ns).to_string(),
                                        table_name: src_table.name.clone(),
                                        object_name: Some(s_fk.name.clone()),
                                        detail: format!(
                                            "Modify foreign key `{}`: {} -> {}",
                                            s_fk.name,
                                            summarize_fk(t_fk),
                                            summarize_fk(s_fk)
                                        ),
                                        source_definition: Some(summarize_fk(s_fk)),
                                        target_definition: Some(summarize_fk(t_fk)),
                                        destructive: false,
                                        migration_sql: format!("{drop_sql}\n{add_sql}"),
                                    },
                                );
                            }
                        }
                    }
                }

                for t_fk in &tgt_table.foreign_keys {
                    let fk_key = t_fk.name.trim().to_ascii_lowercase();
                    if !src_fks.contains_key(&fk_key) {
                        table_changed = true;
                        summary.foreign_keys_changed =
                            summary.foreign_keys_changed.saturating_add(1);
                        let sql = build_drop_fk_sql(&qual_table, t_fk, dialect, &mut warnings);
                        record_item(
                            0,
                            SchemaDiffItem {
                                object_kind: SchemaDiffObjectKind::ForeignKey,
                                change: DiffChangeKind::Removed,
                                namespace: (*src_ns).to_string(),
                                table_name: src_table.name.clone(),
                                object_name: Some(t_fk.name.clone()),
                                detail: format!(
                                    "Drop foreign key `{}` {}",
                                    t_fk.name,
                                    summarize_fk(t_fk)
                                ),
                                source_definition: None,
                                target_definition: Some(summarize_fk(t_fk)),
                                destructive: true,
                                migration_sql: sql,
                            },
                        );
                    }
                }

                if table_changed {
                    summary.tables_modified = summary.tables_modified.saturating_add(1);
                }
            }
        }
    }

    // 2. Tables present in `target` only -> DROP TABLE / DROP VIEW (destructive).
    for (key, (tgt_ns, tgt_table)) in &target_tables {
        if !source_tables.contains_key(key) {
            summary.tables_removed = summary.tables_removed.saturating_add(1);
            let sql = build_drop_table_sql(tgt_ns, tgt_table, dialect);
            let is_view = is_view_kind(&tgt_table.kind);
            if !is_view {
                warnings.push(format!(
                    "Dropping table `{}` permanently deletes all rows in that table.",
                    display_qualified(tgt_ns, &tgt_table.name)
                ));
            }
            record_item(
                6,
                SchemaDiffItem {
                    object_kind: SchemaDiffObjectKind::Table,
                    change: DiffChangeKind::Removed,
                    namespace: (*tgt_ns).to_string(),
                    table_name: tgt_table.name.clone(),
                    object_name: None,
                    detail: format!(
                        "Drop {} `{}`",
                        if is_view { "view" } else { "table" },
                        display_qualified(tgt_ns, &tgt_table.name)
                    ),
                    source_definition: None,
                    target_definition: Some(summarize_table(tgt_table)),
                    destructive: true,
                    migration_sql: sql,
                },
            );
        }
    }

    if destructive_omitted > 0 {
        warnings.push(format!(
            "{destructive_omitted} destructive statement(s) omitted from combined_sql; enable include_destructive to include DROP statements."
        ));
    }

    let mut ordered_sql: Vec<String> = Vec::new();
    ordered_sql.extend(phase_drop_fks);
    ordered_sql.extend(phase_drop_indexes);
    ordered_sql.extend(phase_create_tables);
    ordered_sql.extend(phase_alter_tables);
    ordered_sql.extend(phase_create_indexes);
    ordered_sql.extend(phase_add_fks);
    ordered_sql.extend(phase_drop_tables);

    let combined_sql = ordered_sql.join("\n\n");

    SchemaDiffReport {
        dialect,
        summary,
        items,
        combined_sql,
        warnings,
    }
}

fn index_snapshot_tables(
    snapshot: &SchemaSnapshot,
) -> BTreeMap<(String, String), (&str, &TableMeta)> {
    let mut map = BTreeMap::new();
    for ns in &snapshot.namespaces {
        let ns_key = ns.name.trim().to_ascii_lowercase();
        for table in &ns.tables {
            let tbl_key = table.name.trim().to_ascii_lowercase();
            map.insert((ns_key.clone(), tbl_key), (ns.name.as_str(), table));
        }
    }
    map
}

fn is_view_kind(kind: &str) -> bool {
    kind.to_ascii_uppercase().contains("VIEW")
}

fn display_qualified(ns: &str, name: &str) -> String {
    let trimmed_ns = ns.trim();
    if trimmed_ns.is_empty() {
        name.to_string()
    } else {
        format!("{trimmed_ns}.{name}")
    }
}

fn quote_single_ident(raw: &str, dialect: SqlDialect) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| *c != '\0' && *c != '\r' && *c != '\n')
        .collect();
    match dialect {
        SqlDialect::Mysql
        | SqlDialect::SpannerGoogleSql
        | SqlDialect::ClickHouse
        | SqlDialect::BigQuery => format!("`{}`", cleaned.replace('`', "``")),
        SqlDialect::TSql => format!("[{}]", cleaned.replace(']', "]]")),
        SqlDialect::Postgres
        | SqlDialect::Sqlite
        | SqlDialect::Ansi
        | SqlDialect::Cql
        | SqlDialect::DuckDb
        | SqlDialect::Snowflake
        | SqlDialect::Athena
        | SqlDialect::Oracle => format!("\"{}\"", cleaned.replace('"', "\"\"")),
    }
}

fn format_qualified_table(ns: &str, table: &str, dialect: SqlDialect) -> String {
    let trimmed_ns = ns.trim();
    let q_table = quote_single_ident(table.trim(), dialect);
    if trimmed_ns.is_empty()
        || (dialect == SqlDialect::Sqlite && trimmed_ns.eq_ignore_ascii_case("main"))
    {
        q_table
    } else {
        let q_ns = quote_single_ident(trimmed_ns, dialect);
        format!("{q_ns}.{q_table}")
    }
}

fn sanitize_sql_type(raw: &str, warnings: &mut Vec<String>) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(*c, '\0' | '\r' | '\n' | ';'))
        .collect();
    let stripped = cleaned
        .replace("--", "")
        .replace("/*", "")
        .replace("*/", "");
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        warnings.push("Empty or unsafe SQL column type fell back to TEXT.".to_string());
        "TEXT".to_string()
    } else {
        trimmed.to_string()
    }
}

fn format_clickhouse_type(sql_type: &str, nullable: bool) -> String {
    if !nullable {
        return sql_type.to_string();
    }
    let upper = sql_type.to_ascii_uppercase();
    if upper.starts_with("NULLABLE(")
        || upper.starts_with("ARRAY(")
        || upper.starts_with("MAP(")
        || upper.starts_with("TUPLE(")
        || upper.starts_with("LOWCARDINALITY(NULLABLE(")
    {
        sql_type.to_string()
    } else {
        format!("Nullable({sql_type})")
    }
}

fn format_column_def(col: &ColumnMeta, dialect: SqlDialect, warnings: &mut Vec<String>) -> String {
    let q_col = quote_single_ident(col.name.trim(), dialect);
    let raw_type = sanitize_sql_type(&col.data_type, warnings);
    let sql_type = if dialect == SqlDialect::ClickHouse {
        format_clickhouse_type(&raw_type, col.nullable && !col.is_primary_key)
    } else {
        raw_type
    };
    let mut parts = vec![q_col, sql_type];
    if !col.nullable
        && !matches!(
            dialect,
            SqlDialect::Cql | SqlDialect::ClickHouse | SqlDialect::Athena
        )
    {
        parts.push("NOT NULL".to_string());
    }
    if let Some(default_expr) = col.default_expr.as_deref() {
        let trimmed = default_expr.trim();
        if !trimmed.is_empty() {
            let safe_default = format_safe_default_expr(trimmed, dialect);
            if dialect == SqlDialect::SpannerGoogleSql {
                parts.push(format!("DEFAULT ({safe_default})"));
            } else {
                parts.push(format!("DEFAULT {safe_default}"));
            }
        }
    }
    parts.join(" ")
}

fn build_added_table_sql(
    ns: &str,
    table: &TableMeta,
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    let qual_table = format_qualified_table(ns, &table.name, dialect);
    if is_view_kind(&table.kind) {
        warnings.push(format!(
            "View `{}` cannot be recreated automatically from column metadata alone; supply the CREATE VIEW query manually.",
            display_qualified(ns, &table.name)
        ));
        return format!(
            "-- View {qual_table} exists in source but not in target; recreate view definition manually."
        );
    }
    if table.columns.is_empty() {
        warnings.push(format!(
            "Table `{}` has no columns in source snapshot.",
            display_qualified(ns, &table.name)
        ));
        return format!("-- Table {qual_table} has no columns in source snapshot.");
    }

    let mut defs: Vec<String> =
        Vec::with_capacity(table.columns.len() + table.foreign_keys.len() + 1);
    for col in &table.columns {
        defs.push(format!("  {}", format_column_def(col, dialect, warnings)));
    }

    let pk_cols: Vec<String> = table
        .columns
        .iter()
        .filter(|c| c.is_primary_key)
        .map(|c| quote_single_ident(c.name.trim(), dialect))
        .collect();

    if !pk_cols.is_empty()
        && !matches!(
            dialect,
            SqlDialect::SpannerGoogleSql | SqlDialect::ClickHouse | SqlDialect::Athena
        )
    {
        if dialect == SqlDialect::BigQuery {
            defs.push(format!(
                "  PRIMARY KEY ({}) NOT ENFORCED",
                pk_cols.join(", ")
            ));
        } else {
            defs.push(format!("  PRIMARY KEY ({})", pk_cols.join(", ")));
        }
    }

    if !table.foreign_keys.is_empty() && matches!(dialect, SqlDialect::Sqlite | SqlDialect::DuckDb)
    {
        // SQLite and DuckDB do not support `ALTER TABLE ... ADD CONSTRAINT ... FOREIGN KEY`,
        // so foreign keys on newly added tables must be declared inline inside `CREATE TABLE`.
        for fk in &table.foreign_keys {
            if fk.columns.is_empty() || fk.referenced_columns.is_empty() {
                continue;
            }
            let q_fk = quote_single_ident(fk.name.trim(), dialect);
            let q_cols: Vec<String> = fk
                .columns
                .iter()
                .map(|c| quote_single_ident(c.trim(), dialect))
                .collect();
            let q_ref_table = quote_sql_identifier(fk.referenced_table.trim(), dialect);
            let q_ref_cols: Vec<String> = fk
                .referenced_columns
                .iter()
                .map(|c| quote_single_ident(c.trim(), dialect))
                .collect();
            defs.push(format!(
                "  CONSTRAINT {q_fk} FOREIGN KEY ({}) REFERENCES {q_ref_table} ({})",
                q_cols.join(", "),
                q_ref_cols.join(", ")
            ));
        }
    } else if !table.foreign_keys.is_empty()
        && matches!(
            dialect,
            SqlDialect::ClickHouse | SqlDialect::Cql | SqlDialect::Athena | SqlDialect::BigQuery
        )
    {
        warnings.push(format!(
            "{dialect:?} does not enforce FOREIGN KEY constraints on newly created table `{}`.",
            table.name
        ));
    }

    let mut sql = format!("CREATE TABLE {qual_table} (\n{}\n)", defs.join(",\n"));
    match dialect {
        SqlDialect::SpannerGoogleSql => {
            let spanner_pk = if pk_cols.is_empty() {
                vec![quote_single_ident(table.columns[0].name.trim(), dialect)]
            } else {
                pk_cols
            };
            sql.push_str(&format!(" PRIMARY KEY ({});", spanner_pk.join(", ")));
        }
        SqlDialect::ClickHouse => {
            let order_cols = if pk_cols.is_empty() {
                vec![quote_single_ident(table.columns[0].name.trim(), dialect)]
            } else {
                pk_cols
            };
            sql.push_str(&format!(
                " ENGINE = MergeTree() ORDER BY ({});",
                order_cols.join(", ")
            ));
        }
        _ => sql.push(';'),
    }

    let mut stmts = vec![sql];
    if !table.indexes.is_empty()
        && !matches!(
            dialect,
            SqlDialect::ClickHouse
                | SqlDialect::BigQuery
                | SqlDialect::Athena
                | SqlDialect::Snowflake
        )
    {
        for idx in &table.indexes {
            if !idx.columns.is_empty() {
                stmts.push(build_create_index_sql(
                    ns,
                    &table.name,
                    idx,
                    dialect,
                    warnings,
                ));
            }
        }
    }

    stmts.join("\n")
}

fn build_drop_table_sql(ns: &str, table: &TableMeta, dialect: SqlDialect) -> String {
    let qual_table = format_qualified_table(ns, &table.name, dialect);
    let obj = if is_view_kind(&table.kind) {
        "VIEW"
    } else {
        "TABLE"
    };
    if dialect == SqlDialect::Oracle {
        format!("DROP {obj} {qual_table};")
    } else {
        format!("DROP {obj} IF EXISTS {qual_table};")
    }
}

fn build_add_column_sql(
    qual_table: &str,
    col: &ColumnMeta,
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    let col_def = format_column_def(col, dialect, warnings);
    if matches!(
        dialect,
        SqlDialect::TSql | SqlDialect::Cql | SqlDialect::Oracle
    ) {
        format!("ALTER TABLE {qual_table} ADD {col_def};")
    } else {
        format!("ALTER TABLE {qual_table} ADD COLUMN {col_def};")
    }
}

fn build_drop_column_sql(qual_table: &str, column_name: &str, dialect: SqlDialect) -> String {
    let q_col = quote_single_ident(column_name.trim(), dialect);
    if dialect == SqlDialect::Cql {
        format!("ALTER TABLE {qual_table} DROP {q_col};")
    } else {
        format!("ALTER TABLE {qual_table} DROP COLUMN {q_col};")
    }
}

#[allow(clippy::too_many_arguments)]
fn build_modify_column_sql(
    qual_table: &str,
    desired_col: &ColumnMeta,
    type_changed: bool,
    null_changed: bool,
    default_changed: bool,
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    let q_col = quote_single_ident(desired_col.name.trim(), dialect);
    let sql_type = sanitize_sql_type(&desired_col.data_type, warnings);
    let mut stmts = Vec::new();

    match dialect {
        SqlDialect::Postgres | SqlDialect::Ansi | SqlDialect::DuckDb => {
            if type_changed {
                stmts.push(format!(
                    "ALTER TABLE {qual_table} ALTER COLUMN {q_col} TYPE {sql_type};"
                ));
            }
            if null_changed {
                if desired_col.nullable {
                    stmts.push(format!(
                        "ALTER TABLE {qual_table} ALTER COLUMN {q_col} DROP NOT NULL;"
                    ));
                } else {
                    stmts.push(format!(
                        "ALTER TABLE {qual_table} ALTER COLUMN {q_col} SET NOT NULL;"
                    ));
                }
            }
            if default_changed {
                match desired_col.default_expr.as_deref().map(str::trim) {
                    Some(expr) if !expr.is_empty() => {
                        let safe = format_safe_default_expr(expr, dialect);
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} ALTER COLUMN {q_col} SET DEFAULT {safe};"
                        ));
                    }
                    _ => {
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} ALTER COLUMN {q_col} DROP DEFAULT;"
                        ));
                    }
                }
            }
        }
        SqlDialect::Mysql => {
            let mut clause = format!("ALTER TABLE {qual_table} MODIFY COLUMN {q_col} {sql_type}");
            clause.push_str(if desired_col.nullable {
                " NULL"
            } else {
                " NOT NULL"
            });
            if let Some(expr) = desired_col.default_expr.as_deref().map(str::trim) {
                if !expr.is_empty() {
                    let safe = format_safe_default_expr(expr, dialect);
                    clause.push_str(&format!(" DEFAULT {safe}"));
                }
            }
            clause.push(';');
            stmts.push(clause);
        }
        SqlDialect::Sqlite => {
            stmts.push(format!(
                "-- SQLite requires table rebuild to alter column {q_col} on {qual_table} (desired: {})",
                summarize_column(desired_col)
            ));
            warnings.push(format!(
                "SQLite does not support in-place ALTER COLUMN for `{}`; rebuild the table inside a transaction.",
                desired_col.name
            ));
        }
        SqlDialect::TSql => {
            let null_clause = if desired_col.nullable {
                "NULL"
            } else {
                "NOT NULL"
            };
            stmts.push(format!(
                "ALTER TABLE {qual_table} ALTER COLUMN {q_col} {sql_type} {null_clause};"
            ));
            if default_changed {
                warnings.push(format!(
                    "SQL Server DEFAULT constraint changes on `{}` require dropping/adding the named constraint explicitly.",
                    desired_col.name
                ));
            }
        }
        SqlDialect::Oracle => {
            let mut clause = format!("ALTER TABLE {qual_table} MODIFY ({q_col} {sql_type}");
            if null_changed {
                clause.push_str(if desired_col.nullable {
                    " NULL"
                } else {
                    " NOT NULL"
                });
            }
            if default_changed {
                match desired_col.default_expr.as_deref().map(str::trim) {
                    Some(expr) if !expr.is_empty() => {
                        let safe = format_safe_default_expr(expr, dialect);
                        clause.push_str(&format!(" DEFAULT {safe}"));
                    }
                    _ => clause.push_str(" DEFAULT NULL"),
                }
            }
            clause.push_str(");");
            stmts.push(clause);
        }
        SqlDialect::Snowflake => {
            if type_changed {
                stmts.push(format!(
                    "ALTER TABLE {qual_table} ALTER COLUMN {q_col} SET DATA TYPE {sql_type};"
                ));
            }
            if null_changed {
                if desired_col.nullable {
                    stmts.push(format!(
                        "ALTER TABLE {qual_table} ALTER COLUMN {q_col} DROP NOT NULL;"
                    ));
                } else {
                    stmts.push(format!(
                        "ALTER TABLE {qual_table} ALTER COLUMN {q_col} SET NOT NULL;"
                    ));
                }
            }
            if default_changed {
                match desired_col.default_expr.as_deref().map(str::trim) {
                    Some(expr) if !expr.is_empty() => {
                        let safe = format_safe_default_expr(expr, dialect);
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} ALTER COLUMN {q_col} SET DEFAULT {safe};"
                        ));
                    }
                    _ => {
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} ALTER COLUMN {q_col} DROP DEFAULT;"
                        ));
                    }
                }
            }
        }
        SqlDialect::ClickHouse => {
            let ch_type = format_clickhouse_type(
                &sql_type,
                desired_col.nullable && !desired_col.is_primary_key,
            );
            if default_changed {
                match desired_col.default_expr.as_deref().map(str::trim) {
                    Some(expr) if !expr.is_empty() => {
                        let safe = format_safe_default_expr(expr, dialect);
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} MODIFY COLUMN {q_col} {ch_type} DEFAULT {safe};"
                        ));
                    }
                    _ => {
                        if type_changed || null_changed {
                            stmts.push(format!(
                                "ALTER TABLE {qual_table} MODIFY COLUMN {q_col} {ch_type};"
                            ));
                        }
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} MODIFY COLUMN {q_col} REMOVE DEFAULT;"
                        ));
                    }
                }
            } else {
                stmts.push(format!(
                    "ALTER TABLE {qual_table} MODIFY COLUMN {q_col} {ch_type};"
                ));
            }
        }
        SqlDialect::BigQuery => {
            if type_changed {
                stmts.push(format!(
                    "ALTER TABLE {qual_table} ALTER COLUMN {q_col} SET DATA TYPE {sql_type};"
                ));
            }
            if null_changed {
                if desired_col.nullable {
                    stmts.push(format!(
                        "ALTER TABLE {qual_table} ALTER COLUMN {q_col} DROP NOT NULL;"
                    ));
                } else {
                    stmts.push(format!(
                        "-- BigQuery does not support adding NOT NULL in place on column {q_col}"
                    ));
                    warnings.push(format!(
                        "BigQuery cannot add NOT NULL in place on `{}`.",
                        desired_col.name
                    ));
                }
            }
            if default_changed {
                match desired_col.default_expr.as_deref().map(str::trim) {
                    Some(expr) if !expr.is_empty() => {
                        let safe = format_safe_default_expr(expr, dialect);
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} ALTER COLUMN {q_col} SET DEFAULT {safe};"
                        ));
                    }
                    _ => {
                        stmts.push(format!(
                            "ALTER TABLE {qual_table} ALTER COLUMN {q_col} DROP DEFAULT;"
                        ));
                    }
                }
            }
        }
        SqlDialect::SpannerGoogleSql => {
            let not_null = if desired_col.nullable {
                ""
            } else {
                " NOT NULL"
            };
            stmts.push(format!(
                "ALTER TABLE {qual_table} ALTER COLUMN {q_col} {sql_type}{not_null};"
            ));
            warnings.push(format!(
                "Cloud Spanner restricts in-place ALTER COLUMN on `{}`.",
                desired_col.name
            ));
        }
        SqlDialect::Athena => {
            stmts.push(format!(
                "ALTER TABLE {qual_table} CHANGE COLUMN {q_col} {q_col} {sql_type};"
            ));
        }
        SqlDialect::Cql => {
            stmts.push(format!(
                "-- CQL does not support altering column {q_col} in place (desired type={sql_type})"
            ));
            warnings.push(format!(
                "Cassandra/ScyllaDB CQL does not permit altering column `{}` in place.",
                desired_col.name
            ));
        }
    }

    stmts.join("\n")
}

fn build_primary_key_change_sql(
    qual_table: &str,
    table_name: &str,
    src_pks: &[&str],
    tgt_pks: &[&str],
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    match dialect {
        SqlDialect::Sqlite => {
            warnings.push(format!(
                "SQLite requires table rebuild to change PRIMARY KEY on `{table_name}`."
            ));
            format!(
                "-- SQLite requires table rebuild to change PRIMARY KEY on {qual_table} (target: ({}), source: ({}))",
                tgt_pks.join(", "),
                src_pks.join(", ")
            )
        }
        SqlDialect::ClickHouse
        | SqlDialect::SpannerGoogleSql
        | SqlDialect::Cql
        | SqlDialect::Athena
        | SqlDialect::BigQuery => {
            warnings.push(format!(
                "{dialect:?} does not support in-place PRIMARY KEY modification on `{table_name}`."
            ));
            format!(
                "-- {dialect:?} does not support in-place PRIMARY KEY modification on {qual_table}"
            )
        }
        _ => {
            let mut stmts = Vec::new();
            if !tgt_pks.is_empty() {
                if dialect == SqlDialect::Mysql {
                    stmts.push(format!("ALTER TABLE {qual_table} DROP PRIMARY KEY;"));
                } else {
                    warnings.push(format!(
                        "Primary key changed on `{table_name}`; verify/drop the existing PRIMARY KEY constraint name before applying ADD PRIMARY KEY."
                    ));
                    stmts.push(format!(
                        "-- Drop existing PRIMARY KEY constraint on {qual_table} before adding the new PRIMARY KEY if one exists"
                    ));
                }
            }
            if !src_pks.is_empty() {
                let q_pks: Vec<String> = src_pks
                    .iter()
                    .map(|c| quote_single_ident(c.trim(), dialect))
                    .collect();
                stmts.push(format!(
                    "ALTER TABLE {qual_table} ADD PRIMARY KEY ({});",
                    q_pks.join(", ")
                ));
            }
            stmts.join("\n")
        }
    }
}

fn build_create_index_sql(
    ns: &str,
    table_name: &str,
    idx: &IndexMeta,
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    let q_idx = quote_single_ident(idx.name.trim(), dialect);
    if matches!(
        dialect,
        SqlDialect::ClickHouse | SqlDialect::BigQuery | SqlDialect::Athena | SqlDialect::Snowflake
    ) {
        warnings.push(format!(
            "{dialect:?} does not support standard CREATE INDEX for `{}`; apply engine-specific syntax manually.",
            idx.name
        ));
        return format!("-- {dialect:?} does not support standard CREATE INDEX for {q_idx}");
    }
    if idx.columns.is_empty() {
        warnings.push(format!("Index `{}` has no columns.", idx.name));
        return format!("-- Index {q_idx} has no columns");
    }
    let unique = if idx.unique { "UNIQUE " } else { "" };
    let q_cols: Vec<String> = idx
        .columns
        .iter()
        .map(|c| quote_single_ident(c.trim(), dialect))
        .collect();
    if dialect == SqlDialect::Sqlite {
        let idx_ref = format_qualified_table(ns, &idx.name, dialect);
        let tbl_only = quote_single_ident(table_name.trim(), dialect);
        format!(
            "CREATE {unique}INDEX {idx_ref} ON {tbl_only} ({});",
            q_cols.join(", ")
        )
    } else {
        let qual_table = format_qualified_table(ns, table_name, dialect);
        format!(
            "CREATE {unique}INDEX {q_idx} ON {qual_table} ({});",
            q_cols.join(", ")
        )
    }
}

fn build_drop_index_sql(
    ns: &str,
    table_name: &str,
    index_name: &str,
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    let q_idx = quote_single_ident(index_name.trim(), dialect);
    if matches!(
        dialect,
        SqlDialect::ClickHouse | SqlDialect::BigQuery | SqlDialect::Athena | SqlDialect::Snowflake
    ) {
        warnings.push(format!(
            "{dialect:?} does not support standard DROP INDEX for `{index_name}`; apply engine-specific syntax manually."
        ));
        return format!("-- {dialect:?} does not support standard DROP INDEX for {q_idx}");
    }
    match dialect {
        SqlDialect::Mysql | SqlDialect::TSql => {
            let qual_table = format_qualified_table(ns, table_name, dialect);
            format!("DROP INDEX {q_idx} ON {qual_table};")
        }
        SqlDialect::Oracle => {
            let qual_idx = format_qualified_table(ns, index_name, dialect);
            format!("DROP INDEX {qual_idx};")
        }
        _ => {
            let qual_idx = format_qualified_table(ns, index_name, dialect);
            format!("DROP INDEX IF EXISTS {qual_idx};")
        }
    }
}

fn build_add_fk_sql(
    qual_table: &str,
    fk: &ForeignKeyMeta,
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    let q_fk = quote_single_ident(fk.name.trim(), dialect);
    if dialect == SqlDialect::Sqlite {
        warnings.push(format!(
            "SQLite cannot add foreign key `{}` via ALTER TABLE; rebuild the table in a transaction.",
            fk.name
        ));
        return format!(
            "-- SQLite requires table rebuild to add foreign key {q_fk} on {qual_table}"
        );
    }
    if matches!(
        dialect,
        SqlDialect::ClickHouse | SqlDialect::Cql | SqlDialect::Athena
    ) {
        warnings.push(format!(
            "{dialect:?} does not support FOREIGN KEY constraints; skipped adding `{}`.",
            fk.name
        ));
        return format!(
            "-- {dialect:?} does not support FOREIGN KEY constraints (skipped ADD {q_fk})"
        );
    }
    if fk.columns.is_empty() || fk.referenced_columns.is_empty() {
        warnings.push(format!(
            "Foreign key `{}` is missing local or referenced columns.",
            fk.name
        ));
        return format!("-- Foreign key {q_fk} has incomplete column mapping");
    }
    let q_cols: Vec<String> = fk
        .columns
        .iter()
        .map(|c| quote_single_ident(c.trim(), dialect))
        .collect();
    let q_ref_table = quote_sql_identifier(fk.referenced_table.trim(), dialect);
    let q_ref_cols: Vec<String> = fk
        .referenced_columns
        .iter()
        .map(|c| quote_single_ident(c.trim(), dialect))
        .collect();
    format!(
        "ALTER TABLE {qual_table} ADD CONSTRAINT {q_fk} FOREIGN KEY ({}) REFERENCES {q_ref_table} ({});",
        q_cols.join(", "),
        q_ref_cols.join(", ")
    )
}

fn build_drop_fk_sql(
    qual_table: &str,
    fk: &ForeignKeyMeta,
    dialect: SqlDialect,
    warnings: &mut Vec<String>,
) -> String {
    let q_fk = quote_single_ident(fk.name.trim(), dialect);
    match dialect {
        SqlDialect::Sqlite => {
            warnings.push(format!(
                "SQLite cannot drop foreign key `{}` via ALTER TABLE; rebuild the table in a transaction.",
                fk.name
            ));
            format!("-- SQLite requires table rebuild to drop foreign key {q_fk} on {qual_table}")
        }
        SqlDialect::ClickHouse | SqlDialect::Cql | SqlDialect::Athena => {
            warnings.push(format!(
                "{dialect:?} does not support FOREIGN KEY constraints; skipped dropping `{}`.",
                fk.name
            ));
            format!("-- {dialect:?} does not support FOREIGN KEY constraints (skipped DROP {q_fk})")
        }
        SqlDialect::Mysql => {
            format!("ALTER TABLE {qual_table} DROP FOREIGN KEY {q_fk};")
        }
        _ => {
            format!("ALTER TABLE {qual_table} DROP CONSTRAINT {q_fk};")
        }
    }
}

fn summarize_table(table: &TableMeta) -> String {
    let cols: Vec<String> = table
        .columns
        .iter()
        .map(|c| format!("{} {}", c.name, c.data_type))
        .collect();
    format!("{} ({})", table.name, cols.join(", "))
}

fn summarize_column(col: &ColumnMeta) -> String {
    let mut parts = vec![col.data_type.trim().to_string()];
    parts.push(if col.nullable {
        "NULL".to_string()
    } else {
        "NOT NULL".to_string()
    });
    if col.is_primary_key {
        parts.push("PRIMARY KEY".to_string());
    }
    if let Some(def) = col
        .default_expr
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("DEFAULT {def}"));
    }
    parts.join(" ")
}

fn summarize_index(idx: &IndexMeta) -> String {
    let prefix = if idx.unique { "UNIQUE " } else { "" };
    format!("{prefix}({})", idx.columns.join(", "))
}

fn summarize_fk(fk: &ForeignKeyMeta) -> String {
    format!(
        "({}) -> {}({})",
        fk.columns.join(", "),
        fk.referenced_table,
        fk.referenced_columns.join(", ")
    )
}

fn fk_equals(a: &ForeignKeyMeta, b: &ForeignKeyMeta) -> bool {
    a.referenced_table.eq_ignore_ascii_case(&b.referenced_table)
        && a.columns.len() == b.columns.len()
        && a.referenced_columns.len() == b.referenced_columns.len()
        && a.columns
            .iter()
            .zip(&b.columns)
            .all(|(x, y)| x.eq_ignore_ascii_case(y))
        && a.referenced_columns
            .iter()
            .zip(&b.referenced_columns)
            .all(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn normalize_type_for_cmp(raw: &str) -> String {
    raw.split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
}

fn normalize_default_for_cmp(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn format_safe_default_expr(raw: &str, dialect: SqlDialect) -> String {
    let trimmed = raw.trim();
    if let Some(atom) = match_safe_default_atom(trimmed) {
        return atom;
    }
    if let Some(unquoted) = unquote_single_quoted(trimmed) {
        return format_sql_literal(Some(&unquoted), dialect);
    }
    // Strip outer balanced parens common in SQL Server / Postgres defaults (e.g. `(0)`, `('a')`).
    if trimmed.starts_with('(') && trimmed.ends_with(')') && trimmed.len() >= 2 {
        let inner = trimmed[1..trimmed.len() - 1].trim();
        if let Some(atom) = match_safe_default_atom(inner) {
            return atom;
        }
        if let Some(unquoted) = unquote_single_quoted(inner) {
            return format_sql_literal(Some(&unquoted), dialect);
        }
    }
    format_sql_literal(Some(trimmed), dialect)
}

fn match_safe_default_atom(trimmed: &str) -> Option<String> {
    let upper = trimmed.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "NULL"
            | "TRUE"
            | "FALSE"
            | "CURRENT_TIMESTAMP"
            | "CURRENT_DATE"
            | "CURRENT_TIME"
            | "NOW()"
            | "CURRENT_TIMESTAMP()"
            | "GEN_RANDOM_UUID()"
            | "UUID()"
            | "GETDATE()"
            | "GETUTCDATE()"
            | "SYSDATETIME()"
            | "SYSDATE"
            | "SYSTIMESTAMP"
            | "NEWID()"
            | "NEWSEQUENTIALID()"
    ) {
        return Some(upper);
    }
    if is_safe_numeric_literal(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

fn is_safe_numeric_literal(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let body = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('+'))
        .unwrap_or(s);
    if body.is_empty() {
        return false;
    }
    let mut saw_digit = false;
    let mut saw_dot = false;
    for b in body.bytes() {
        if b.is_ascii_digit() {
            saw_digit = true;
        } else if b == b'.' && !saw_dot {
            saw_dot = true;
        } else {
            return false;
        }
    }
    saw_digit
}

fn unquote_single_quoted(s: &str) -> Option<String> {
    let inner = s.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            if chars.peek() == Some(&'\'') {
                let _ = chars.next();
                out.push('\'');
            } else {
                return None;
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// Deduplicated sorted list of namespace names across two snapshots (helper for UI / tests).
pub fn collect_snapshot_namespaces(
    source: &SchemaSnapshot,
    target: &SchemaSnapshot,
) -> Vec<String> {
    let mut set = BTreeSet::new();
    for ns in &source.namespaces {
        set.insert(ns.name.clone());
    }
    for ns in &target.namespaces {
        set.insert(ns.name.clone());
    }
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::SchemaNamespace;

    fn col(
        name: &str,
        data_type: &str,
        nullable: bool,
        pk: bool,
        default: Option<&str>,
    ) -> ColumnMeta {
        ColumnMeta {
            name: name.to_string(),
            data_type: data_type.to_string(),
            nullable,
            is_primary_key: pk,
            default_expr: default.map(ToString::to_string),
        }
    }

    fn idx(name: &str, cols: &[&str], unique: bool) -> IndexMeta {
        IndexMeta {
            name: name.to_string(),
            columns: cols.iter().map(|c| (*c).to_string()).collect(),
            unique,
        }
    }

    fn fk(name: &str, cols: &[&str], ref_table: &str, ref_cols: &[&str]) -> ForeignKeyMeta {
        ForeignKeyMeta {
            name: name.to_string(),
            columns: cols.iter().map(|c| (*c).to_string()).collect(),
            referenced_table: ref_table.to_string(),
            referenced_columns: ref_cols.iter().map(|c| (*c).to_string()).collect(),
        }
    }

    fn table(
        name: &str,
        columns: Vec<ColumnMeta>,
        indexes: Vec<IndexMeta>,
        foreign_keys: Vec<ForeignKeyMeta>,
    ) -> TableMeta {
        TableMeta {
            name: name.to_string(),
            kind: "TABLE".to_string(),
            columns,
            indexes,
            foreign_keys,
            parent_table: None,
        }
    }

    fn snapshot(ns: &str, tables: Vec<TableMeta>) -> SchemaSnapshot {
        SchemaSnapshot {
            namespaces: vec![SchemaNamespace {
                name: ns.to_string(),
                tables,
            }],
        }
    }

    #[test]
    fn identical_schemas_produce_zero_diff() {
        let s = snapshot(
            "public",
            vec![table(
                "users",
                vec![
                    col("id", "BIGINT", false, true, None),
                    col("email", "VARCHAR(255)", false, false, None),
                ],
                vec![idx("idx_users_email", &["email"], true)],
                vec![],
            )],
        );
        let report = diff_schemas(&s, &s, SqlDialect::Postgres, &SchemaDiffOptions::default());
        assert_eq!(report.summary, SchemaDiffSummary::default());
        assert!(report.items.is_empty());
        assert!(report.combined_sql.is_empty());
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn destructive_gating_reports_items_but_omits_from_combined_sql_by_default() {
        let source = snapshot(
            "public",
            vec![table(
                "users",
                vec![
                    col("id", "BIGINT", false, true, None),
                    col("email", "TEXT", false, false, None),
                ],
                vec![],
                vec![],
            )],
        );
        let target = snapshot(
            "public",
            vec![
                table(
                    "users",
                    vec![
                        col("id", "BIGINT", false, true, None),
                        col("legacy_note", "TEXT", true, false, None),
                    ],
                    vec![idx("idx_legacy", &["legacy_note"], false)],
                    vec![],
                ),
                table(
                    "obsolete_audit",
                    vec![col("id", "INT", false, true, None)],
                    vec![],
                    vec![],
                ),
            ],
        );

        let safe_report = diff_schemas(
            &source,
            &target,
            SqlDialect::Postgres,
            &SchemaDiffOptions {
                include_destructive: false,
            },
        );
        assert_eq!(safe_report.summary.tables_removed, 1);
        assert_eq!(safe_report.summary.columns_added, 1);
        assert_eq!(safe_report.summary.columns_removed, 1);
        assert_eq!(safe_report.summary.indexes_changed, 1);
        assert_eq!(safe_report.summary.destructive_count, 3);

        // Destructive items are present in `items` with previews...
        let destructive_items: Vec<&SchemaDiffItem> =
            safe_report.items.iter().filter(|i| i.destructive).collect();
        assert_eq!(destructive_items.len(), 3);
        assert!(destructive_items.iter().any(|i| i
            .migration_sql
            .contains("DROP TABLE IF EXISTS \"public\".\"obsolete_audit\";")));
        assert!(destructive_items
            .iter()
            .any(|i| i.migration_sql.contains("DROP COLUMN \"legacy_note\";")));
        assert!(destructive_items.iter().any(|i| i
            .migration_sql
            .contains("DROP INDEX IF EXISTS \"public\".\"idx_legacy\";")));

        // ...but omitted from `combined_sql` when `include_destructive == false`!
        assert!(safe_report
            .combined_sql
            .contains("ADD COLUMN \"email\" TEXT NOT NULL;"));
        assert!(!safe_report.combined_sql.contains("DROP TABLE"));
        assert!(!safe_report.combined_sql.contains("DROP COLUMN"));
        assert!(!safe_report.combined_sql.contains("DROP INDEX"));
        assert!(safe_report
            .warnings
            .iter()
            .any(|w| w.contains("omitted from combined_sql")));

        // When `include_destructive == true`, destructive statements ARE included in `combined_sql`.
        let full_report = diff_schemas(
            &source,
            &target,
            SqlDialect::Postgres,
            &SchemaDiffOptions {
                include_destructive: true,
            },
        );
        assert!(full_report
            .combined_sql
            .contains("DROP TABLE IF EXISTS \"public\".\"obsolete_audit\";"));
        assert!(full_report
            .combined_sql
            .contains("DROP COLUMN \"legacy_note\";"));
        assert!(full_report
            .combined_sql
            .contains("DROP INDEX IF EXISTS \"public\".\"idx_legacy\";"));
        assert!(full_report
            .combined_sql
            .contains("ADD COLUMN \"email\" TEXT NOT NULL;"));
    }

    #[test]
    fn postgres_ddl_columns_indexes_fks_and_quoting() {
        let source = snapshot(
            "public",
            vec![
                table(
                    "orders",
                    vec![
                        col("id", "BIGINT", false, true, None),
                        col("user_id", "BIGINT", false, false, None),
                        col("status", "VARCHAR(64)", false, false, Some("'pending'")),
                    ],
                    vec![idx("idx_orders_status", &["status"], false)],
                    vec![fk("fk_orders_user", &["user_id"], "public.users", &["id"])],
                ),
                table(
                    "payments",
                    vec![
                        col("id", "BIGINT", false, true, None),
                        col("order_id", "BIGINT", false, false, None),
                    ],
                    vec![idx("idx_payments_order", &["order_id"], true)],
                    vec![fk(
                        "fk_payments_order",
                        &["order_id"],
                        "public.orders",
                        &["id"],
                    )],
                ),
            ],
        );
        let target = snapshot(
            "public",
            vec![table(
                "orders",
                vec![
                    col("id", "BIGINT", false, true, None),
                    col("user_id", "BIGINT", false, false, None),
                    col("status", "VARCHAR(32)", true, false, None),
                ],
                vec![],
                vec![],
            )],
        );

        let report = diff_schemas(
            &source,
            &target,
            SqlDialect::Postgres,
            &SchemaDiffOptions::default(),
        );
        assert_eq!(report.summary.tables_added, 1);
        assert_eq!(report.summary.tables_modified, 1);
        assert_eq!(report.summary.columns_modified, 1);
        assert_eq!(report.summary.indexes_changed, 1);
        assert_eq!(report.summary.foreign_keys_changed, 1);
        assert!(report
            .combined_sql
            .contains("CREATE TABLE \"public\".\"payments\""));
        assert!(report.combined_sql.contains(
            "CREATE UNIQUE INDEX \"idx_payments_order\" ON \"public\".\"payments\" (\"order_id\");"
        ));
        assert!(report.combined_sql.contains(
            "ALTER TABLE \"public\".\"orders\" ALTER COLUMN \"status\" TYPE VARCHAR(64);"
        ));
        assert!(report
            .combined_sql
            .contains("ALTER TABLE \"public\".\"orders\" ALTER COLUMN \"status\" SET NOT NULL;"));
        assert!(report.combined_sql.contains(
            "ALTER TABLE \"public\".\"orders\" ALTER COLUMN \"status\" SET DEFAULT 'pending';"
        ));
        assert!(report
            .combined_sql
            .contains("CREATE INDEX \"idx_orders_status\" ON \"public\".\"orders\" (\"status\");"));
        assert!(report.combined_sql.contains("ALTER TABLE \"public\".\"orders\" ADD CONSTRAINT \"fk_orders_user\" FOREIGN KEY (\"user_id\") REFERENCES \"public\".\"users\" (\"id\");"));
    }

    #[test]
    fn mysql_and_tidb_backtick_quoting_and_modify_column() {
        let source = snapshot(
            "shop",
            vec![table(
                "items",
                vec![
                    col("id", "BIGINT", false, true, None),
                    col("title", "VARCHAR(255)", false, false, Some("'untitled'")),
                ],
                vec![idx("idx_title", &["title"], false)],
                vec![],
            )],
        );
        let target = snapshot(
            "shop",
            vec![table(
                "items",
                vec![
                    col("id", "BIGINT", false, true, None),
                    col("title", "VARCHAR(100)", true, false, None),
                ],
                vec![idx("idx_old", &["id"], false)],
                vec![],
            )],
        );

        let report = diff_schemas(
            &source,
            &target,
            SqlDialect::Mysql,
            &SchemaDiffOptions {
                include_destructive: true,
            },
        );
        assert!(report
            .combined_sql
            .contains("ALTER TABLE `shop`.`items` MODIFY COLUMN `title` VARCHAR(255) NOT NULL DEFAULT 'untitled';"));
        assert!(report
            .combined_sql
            .contains("DROP INDEX `idx_old` ON `shop`.`items`;"));
        assert!(report
            .combined_sql
            .contains("CREATE INDEX `idx_title` ON `shop`.`items` (`title`);"));
    }

    #[test]
    fn sqlite_honest_table_rebuild_notes_and_main_unqualified_ddl() {
        let source = snapshot(
            "main",
            vec![table(
                "notes",
                vec![
                    col("id", "INTEGER", false, true, None),
                    col("body", "TEXT", false, false, None),
                    col("pinned", "INTEGER", false, false, Some("0")),
                ],
                vec![idx("idx_notes_pinned", &["pinned"], false)],
                vec![fk("fk_notes_user", &["id"], "users", &["id"])],
            )],
        );
        let target = snapshot(
            "main",
            vec![table(
                "notes",
                vec![
                    col("id", "INTEGER", false, true, None),
                    col("body", "VARCHAR(64)", true, false, None),
                ],
                vec![],
                vec![],
            )],
        );

        let report = diff_schemas(
            &source,
            &target,
            SqlDialect::Sqlite,
            &SchemaDiffOptions::default(),
        );
        assert!(report
            .combined_sql
            .contains("ALTER TABLE \"notes\" ADD COLUMN \"pinned\" INTEGER NOT NULL DEFAULT 0;"));
        assert!(report
            .combined_sql
            .contains("-- SQLite requires table rebuild to alter column \"body\""));
        assert!(report
            .combined_sql
            .contains("CREATE INDEX \"idx_notes_pinned\" ON \"notes\" (\"pinned\");"));
        assert!(report
            .combined_sql
            .contains("-- SQLite requires table rebuild to add foreign key \"fk_notes_user\""));
        assert!(report.warnings.iter().any(|w| w.contains("SQLite")));
    }

    #[test]
    fn oracle_and_snowflake_and_mssql_quoting_and_ddl() {
        let source = snapshot(
            "APP",
            vec![table(
                "METRICS",
                vec![
                    col("ID", "NUMBER(19)", false, true, None),
                    col("SCORE", "NUMBER(10,2)", false, false, Some("0")),
                ],
                vec![],
                vec![],
            )],
        );
        let target = snapshot(
            "APP",
            vec![table(
                "METRICS",
                vec![
                    col("ID", "NUMBER(19)", false, true, None),
                    col("SCORE", "NUMBER(8,2)", true, false, None),
                ],
                vec![],
                vec![],
            )],
        );

        let oracle = diff_schemas(
            &source,
            &target,
            SqlDialect::Oracle,
            &SchemaDiffOptions::default(),
        );
        assert!(oracle.combined_sql.contains(
            "ALTER TABLE \"APP\".\"METRICS\" MODIFY (\"SCORE\" NUMBER(10,2) NOT NULL DEFAULT 0);"
        ));

        let snowflake = diff_schemas(
            &source,
            &target,
            SqlDialect::Snowflake,
            &SchemaDiffOptions::default(),
        );
        assert!(snowflake.combined_sql.contains(
            "ALTER TABLE \"APP\".\"METRICS\" ALTER COLUMN \"SCORE\" SET DATA TYPE NUMBER(10,2);"
        ));
        assert!(snowflake
            .combined_sql
            .contains("ALTER TABLE \"APP\".\"METRICS\" ALTER COLUMN \"SCORE\" SET NOT NULL;"));

        let mssql = diff_schemas(
            &source,
            &target,
            SqlDialect::TSql,
            &SchemaDiffOptions::default(),
        );
        assert!(mssql
            .combined_sql
            .contains("ALTER TABLE [APP].[METRICS] ALTER COLUMN [SCORE] NUMBER(10,2) NOT NULL;"));
    }

    #[test]
    fn primary_key_and_fk_and_index_modifications_detected() {
        let source = snapshot(
            "public",
            vec![table(
                "memberships",
                vec![
                    col("org_id", "BIGINT", false, true, None),
                    col("user_id", "BIGINT", false, true, None),
                ],
                vec![idx("idx_member", &["org_id", "user_id"], true)],
                vec![fk("fk_member_user", &["user_id"], "public.users", &["id"])],
            )],
        );
        let target = snapshot(
            "public",
            vec![table(
                "memberships",
                vec![
                    col("org_id", "BIGINT", false, true, None),
                    col("user_id", "BIGINT", false, false, None),
                ],
                vec![idx("idx_member", &["org_id"], false)],
                vec![fk(
                    "fk_member_user",
                    &["user_id"],
                    "public.accounts",
                    &["id"],
                )],
            )],
        );

        let report = diff_schemas(
            &source,
            &target,
            SqlDialect::Postgres,
            &SchemaDiffOptions::default(),
        );
        assert_eq!(report.summary.tables_modified, 1);
        assert_eq!(report.summary.indexes_changed, 1);
        assert_eq!(report.summary.foreign_keys_changed, 1);
        assert!(report
            .items
            .iter()
            .any(|i| i.object_kind == SchemaDiffObjectKind::PrimaryKey));
        assert!(report
            .combined_sql
            .contains("ADD PRIMARY KEY (\"org_id\", \"user_id\")"));
        assert!(report
            .combined_sql
            .contains("DROP INDEX IF EXISTS \"public\".\"idx_member\";"));
        assert!(report.combined_sql.contains("CREATE UNIQUE INDEX \"idx_member\" ON \"public\".\"memberships\" (\"org_id\", \"user_id\");"));
        assert!(report
            .combined_sql
            .contains("DROP CONSTRAINT \"fk_member_user\";"));
        assert!(report
            .combined_sql
            .contains("REFERENCES \"public\".\"users\" (\"id\");"));
    }

    #[test]
    fn duckdb_clickhouse_and_embedded_quote_escaping_work() {
        let source = snapshot(
            "analytics",
            vec![table(
                "user\"events",
                vec![
                    col("id", "UInt64", false, true, None),
                    col("payload", "String", true, false, None),
                ],
                vec![],
                vec![],
            )],
        );
        let empty = SchemaSnapshot { namespaces: vec![] };

        let duck = diff_schemas(
            &source,
            &empty,
            SqlDialect::DuckDb,
            &SchemaDiffOptions::default(),
        );
        assert!(duck
            .combined_sql
            .contains("CREATE TABLE \"analytics\".\"user\"\"events\""));

        let ch = diff_schemas(
            &source,
            &empty,
            SqlDialect::ClickHouse,
            &SchemaDiffOptions::default(),
        );
        assert!(ch
            .combined_sql
            .contains("CREATE TABLE `analytics`.`user\"events`"));
        assert!(ch.combined_sql.contains("Nullable(String)"));
        assert!(ch
            .combined_sql
            .contains("ENGINE = MergeTree() ORDER BY (`id`);"));
    }

    #[test]
    fn multi_namespace_and_json_camel_case_serialization() {
        let source = SchemaSnapshot {
            namespaces: vec![
                SchemaNamespace {
                    name: "public".to_string(),
                    tables: vec![table(
                        "users",
                        vec![col("id", "BIGINT", false, true, None)],
                        vec![],
                        vec![],
                    )],
                },
                SchemaNamespace {
                    name: "billing".to_string(),
                    tables: vec![table(
                        "invoices",
                        vec![col("id", "BIGINT", false, true, None)],
                        vec![],
                        vec![],
                    )],
                },
            ],
        };
        let target = snapshot(
            "public",
            vec![table(
                "users",
                vec![col("id", "BIGINT", false, true, None)],
                vec![],
                vec![],
            )],
        );

        let report = diff_schemas(
            &source,
            &target,
            SqlDialect::Postgres,
            &SchemaDiffOptions::default(),
        );
        assert_eq!(report.summary.tables_added, 1);
        assert_eq!(report.summary.tables_removed, 0);
        assert_eq!(report.summary.tables_modified, 0);
        assert!(report
            .combined_sql
            .contains("CREATE TABLE \"billing\".\"invoices\""));

        let json = serde_json::to_value(&report).expect("serialize report");
        assert!(json.get("combinedSql").is_some());
        assert!(json["summary"].get("tablesAdded").is_some());
        assert!(json["summary"].get("destructiveCount").is_some());
        assert!(json["items"][0].get("migrationSql").is_some());
        assert!(json["items"][0].get("objectKind").is_some());
        assert!(json["items"][0].get("tableName").is_some());
    }

    #[test]
    fn added_tables_defer_foreign_keys_to_phase_5_for_non_sqlite_dialects() {
        let source = snapshot(
            "public",
            vec![
                table(
                    "accounts",
                    vec![
                        col("id", "BIGINT", false, true, None),
                        col("user_id", "BIGINT", false, false, None),
                    ],
                    vec![],
                    vec![fk(
                        "fk_accounts_user",
                        &["user_id"],
                        "public.users",
                        &["id"],
                    )],
                ),
                table(
                    "users",
                    vec![col("id", "BIGINT", false, true, None)],
                    vec![],
                    vec![],
                ),
            ],
        );
        let empty = SchemaSnapshot { namespaces: vec![] };

        let pg = diff_schemas(
            &source,
            &empty,
            SqlDialect::Postgres,
            &SchemaDiffOptions::default(),
        );
        let create_accounts = pg
            .combined_sql
            .find("CREATE TABLE \"public\".\"accounts\"")
            .expect("accounts CREATE TABLE");
        let create_users = pg
            .combined_sql
            .find("CREATE TABLE \"public\".\"users\"")
            .expect("users CREATE TABLE");
        let add_fk = pg
            .combined_sql
            .find("ALTER TABLE \"public\".\"accounts\" ADD CONSTRAINT \"fk_accounts_user\" FOREIGN KEY")
            .expect("deferred ADD CONSTRAINT FOREIGN KEY");
        assert!(
            create_accounts < add_fk && create_users < add_fk,
            "expected both CREATE TABLEs before deferred FK:\n{}",
            pg.combined_sql
        );

        // SQLite retains inline FK inside CREATE TABLE
        let sqlite = diff_schemas(
            &source,
            &empty,
            SqlDialect::Sqlite,
            &SchemaDiffOptions::default(),
        );
        assert!(sqlite
            .combined_sql
            .contains("CONSTRAINT \"fk_accounts_user\" FOREIGN KEY"));
        assert!(!sqlite.combined_sql.contains("ALTER TABLE"));
    }
}
