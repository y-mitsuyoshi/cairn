//! Pure, read-only dialect-safe DDL SQL preview generators and table schema diff engine.
//!
//! Security invariant: this module NEVER executes SQL. Every generated preview MUST be
//! routed through `execute_sql` so `PreExecutionPolicy`, Read-Only mode, Destructive DDL
//! confirmation, Production confirmation, and `AuditSink` are enforced uniformly.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::driver::{ColumnMeta, ForeignKeyMeta, IndexMeta, SqlDialect, TableMeta};
use crate::error::{CairnError, CairnResult};
use crate::lexer::format_sql_literal;

const MAX_IDENT_LEN: usize = 256;
const MAX_SQL_TYPE_LEN: usize = 128;

fn default_nullable() -> bool {
    true
}

/// Column definition specification for `CREATE TABLE` and `ALTER TABLE ADD COLUMN`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDefSpec {
    pub name: String,
    pub data_type: String,
    #[serde(default = "default_nullable")]
    pub nullable: bool,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub unique: bool,
    #[serde(default)]
    pub auto_increment: bool,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

/// Specification for generating a `CREATE TABLE` DDL preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTableSpec {
    #[serde(default)]
    pub namespace: Option<String>,
    pub table_name: String,
    pub columns: Vec<ColumnDefSpec>,
    #[serde(default)]
    pub if_not_exists: bool,
    #[serde(default)]
    pub comment: Option<String>,
}

/// Specification for generating an `ALTER TABLE ... ADD COLUMN` DDL preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddColumnSpec {
    #[serde(default)]
    pub namespace: Option<String>,
    pub table_name: String,
    pub column: ColumnDefSpec,
}

/// Specification for generating an `ALTER TABLE ... DROP COLUMN` DDL preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropColumnSpec {
    #[serde(default)]
    pub namespace: Option<String>,
    pub table_name: String,
    pub column_name: String,
    #[serde(default)]
    pub if_exists: bool,
}

/// Specification for generating a `CREATE [UNIQUE] INDEX` DDL preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIndexSpec {
    #[serde(default)]
    pub namespace: Option<String>,
    pub table_name: String,
    pub index_name: String,
    pub columns: Vec<String>,
    #[serde(default)]
    pub unique: bool,
    #[serde(default)]
    pub if_not_exists: bool,
}

/// Specification for generating a `DROP INDEX` DDL preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropIndexSpec {
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub table_name: Option<String>,
    pub index_name: String,
    #[serde(default)]
    pub if_exists: bool,
}

/// Specification for generating a `TRUNCATE TABLE` (or dialect equivalent) preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TruncateTableSpec {
    #[serde(default)]
    pub namespace: Option<String>,
    pub table_name: String,
}

/// Specification for generating a `DROP TABLE` preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropTableSpec {
    #[serde(default)]
    pub namespace: Option<String>,
    pub table_name: String,
    #[serde(default)]
    pub if_exists: bool,
    #[serde(default)]
    pub cascade: bool,
}

/// Specification for generating a `CREATE DATABASE` (or CQL `CREATE KEYSPACE`) preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateDatabaseSpec {
    pub database_name: String,
    #[serde(default)]
    pub if_not_exists: bool,
}

/// Tagged DDL preview action accepted by `build_ddl_sql`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DdlAction {
    CreateTable(CreateTableSpec),
    AddColumn(AddColumnSpec),
    DropColumn(DropColumnSpec),
    CreateIndex(CreateIndexSpec),
    DropIndex(DropIndexSpec),
    TruncateTable(TruncateTableSpec),
    DropTable(DropTableSpec),
    CreateDatabase(CreateDatabaseSpec),
}

/// Change classification for a schema diff entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffChangeKind {
    Added,
    Removed,
    Modified,
}

/// Single column difference between source and target table schemas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDiffItem {
    pub column_name: String,
    pub change: DiffChangeKind,
    pub source_type: Option<String>,
    pub target_type: Option<String>,
    pub source_nullable: Option<bool>,
    pub target_nullable: Option<bool>,
    pub source_default: Option<String>,
    pub target_default: Option<String>,
    pub source_primary_key: Option<bool>,
    pub target_primary_key: Option<bool>,
}

/// Single index difference between source and target table schemas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexDiffItem {
    pub index_name: String,
    pub change: DiffChangeKind,
    pub source_columns: Vec<String>,
    pub target_columns: Vec<String>,
    pub source_unique: Option<bool>,
    pub target_unique: Option<bool>,
}

/// Single foreign key constraint difference between source and target table schemas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignKeyDiffItem {
    pub constraint_name: String,
    pub change: DiffChangeKind,
    pub source_summary: Option<String>,
    pub target_summary: Option<String>,
}

/// Structured table schema diff with dialect-safe migration SQL preview and warnings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDiffResult {
    pub source_table: String,
    pub target_table: String,
    pub dialect: SqlDialect,
    pub is_identical: bool,
    pub column_diffs: Vec<ColumnDiffItem>,
    pub index_diffs: Vec<IndexDiffItem>,
    pub foreign_key_diffs: Vec<ForeignKeyDiffItem>,
    pub migration_sql: String,
    pub warnings: Vec<String>,
}

/// Generate a pure, dialect-safe SQL DDL preview string for `action`.
pub fn build_ddl_sql(action: &DdlAction, dialect: SqlDialect) -> CairnResult<String> {
    match action {
        DdlAction::CreateTable(spec) => build_create_table_sql(spec, dialect),
        DdlAction::AddColumn(spec) => build_add_column_sql(spec, dialect),
        DdlAction::DropColumn(spec) => build_drop_column_sql(spec, dialect),
        DdlAction::CreateIndex(spec) => build_create_index_sql(spec, dialect),
        DdlAction::DropIndex(spec) => build_drop_index_sql(spec, dialect),
        DdlAction::TruncateTable(spec) => build_truncate_table_sql(spec, dialect),
        DdlAction::DropTable(spec) => build_drop_table_sql(spec, dialect),
        DdlAction::CreateDatabase(spec) => build_create_database_sql(spec, dialect),
    }
}

/// Compare `source` (existing) against `target` (desired) table metadata and generate a
/// dialect-aware `SchemaDiffResult` with migration SQL preview and safety warnings.
pub fn diff_table_schemas(
    source: &TableMeta,
    target: &TableMeta,
    dialect: SqlDialect,
) -> CairnResult<SchemaDiffResult> {
    let table_name = validate_qualified_ident_string(&source.name, dialect)?;
    let _ = validate_qualified_ident_string(&target.name, dialect)?;

    let mut warnings = Vec::new();
    let mut statements = Vec::new();

    // 1. Compare columns
    let source_cols: BTreeMap<String, &ColumnMeta> = source
        .columns
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();
    let target_cols: BTreeMap<String, &ColumnMeta> = target
        .columns
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();

    let mut column_diffs = Vec::new();

    // Added & modified columns (preserve target declaration order)
    for t_col in &target.columns {
        let key = t_col.name.to_ascii_lowercase();
        match source_cols.get(&key) {
            None => {
                column_diffs.push(ColumnDiffItem {
                    column_name: t_col.name.clone(),
                    change: DiffChangeKind::Added,
                    source_type: None,
                    target_type: Some(t_col.data_type.clone()),
                    source_nullable: None,
                    target_nullable: Some(t_col.nullable),
                    source_default: None,
                    target_default: t_col.default_expr.clone(),
                    source_primary_key: None,
                    target_primary_key: Some(t_col.is_primary_key),
                });
                let col_sql = format_meta_column_def(t_col, dialect)?;
                let stmt = if dialect == SqlDialect::TSql {
                    format!("ALTER TABLE {table_name} ADD {col_sql};")
                } else {
                    format!("ALTER TABLE {table_name} ADD COLUMN {col_sql};")
                };
                statements.push(stmt);
                if t_col.is_primary_key {
                    warnings.push(format!(
                        "Column `{}` is marked PRIMARY KEY in target; adding a primary key column typically requires manual key/table migration.",
                        t_col.name
                    ));
                }
            }
            Some(s_col) => {
                let type_changed = normalize_type_for_cmp(&s_col.data_type)
                    != normalize_type_for_cmp(&t_col.data_type);
                let null_changed = s_col.nullable != t_col.nullable;
                let default_changed = normalize_default_for_cmp(s_col.default_expr.as_deref())
                    != normalize_default_for_cmp(t_col.default_expr.as_deref());
                let pk_changed = s_col.is_primary_key != t_col.is_primary_key;

                if type_changed || null_changed || default_changed || pk_changed {
                    column_diffs.push(ColumnDiffItem {
                        column_name: t_col.name.clone(),
                        change: DiffChangeKind::Modified,
                        source_type: Some(s_col.data_type.clone()),
                        target_type: Some(t_col.data_type.clone()),
                        source_nullable: Some(s_col.nullable),
                        target_nullable: Some(t_col.nullable),
                        source_default: s_col.default_expr.clone(),
                        target_default: t_col.default_expr.clone(),
                        source_primary_key: Some(s_col.is_primary_key),
                        target_primary_key: Some(t_col.is_primary_key),
                    });

                    emit_column_modification_sql(
                        &table_name,
                        t_col,
                        type_changed,
                        null_changed,
                        default_changed,
                        dialect,
                        &mut statements,
                        &mut warnings,
                    )?;

                    if pk_changed {
                        warnings.push(format!(
                            "Primary key membership changed on column `{}`; manual table rebuild or constraint update is required.",
                            t_col.name
                        ));
                    }
                }
            }
        }
    }

    // Removed columns (preserve source declaration order)
    for s_col in &source.columns {
        let key = s_col.name.to_ascii_lowercase();
        if !target_cols.contains_key(&key) {
            column_diffs.push(ColumnDiffItem {
                column_name: s_col.name.clone(),
                change: DiffChangeKind::Removed,
                source_type: Some(s_col.data_type.clone()),
                target_type: None,
                source_nullable: Some(s_col.nullable),
                target_nullable: None,
                source_default: s_col.default_expr.clone(),
                target_default: None,
                source_primary_key: Some(s_col.is_primary_key),
                target_primary_key: None,
            });
            let q_col = quote_ident_segment(&s_col.name, dialect)?;
            statements.push(format!("ALTER TABLE {table_name} DROP COLUMN {q_col};"));
            warnings.push(format!(
                "Dropping column `{}` permanently deletes stored data in that column.",
                s_col.name
            ));
        }
    }

    // 2. Compare indexes
    let source_idxs: BTreeMap<String, &IndexMeta> = source
        .indexes
        .iter()
        .map(|i| (i.name.to_ascii_lowercase(), i))
        .collect();
    let target_idxs: BTreeMap<String, &IndexMeta> = target
        .indexes
        .iter()
        .map(|i| (i.name.to_ascii_lowercase(), i))
        .collect();

    let mut index_diffs = Vec::new();
    for t_idx in &target.indexes {
        let key = t_idx.name.to_ascii_lowercase();
        match source_idxs.get(&key) {
            None => {
                index_diffs.push(IndexDiffItem {
                    index_name: t_idx.name.clone(),
                    change: DiffChangeKind::Added,
                    source_columns: Vec::new(),
                    target_columns: t_idx.columns.clone(),
                    source_unique: None,
                    target_unique: Some(t_idx.unique),
                });
                statements.push(build_create_index_from_meta(&table_name, t_idx, dialect)?);
            }
            Some(s_idx) => {
                let same_cols = s_idx.columns.len() == t_idx.columns.len()
                    && s_idx
                        .columns
                        .iter()
                        .zip(&t_idx.columns)
                        .all(|(a, b)| a.eq_ignore_ascii_case(b));
                if !same_cols || s_idx.unique != t_idx.unique {
                    index_diffs.push(IndexDiffItem {
                        index_name: t_idx.name.clone(),
                        change: DiffChangeKind::Modified,
                        source_columns: s_idx.columns.clone(),
                        target_columns: t_idx.columns.clone(),
                        source_unique: Some(s_idx.unique),
                        target_unique: Some(t_idx.unique),
                    });
                    statements.push(build_drop_index_for_table(
                        &table_name,
                        &s_idx.name,
                        dialect,
                    )?);
                    statements.push(build_create_index_from_meta(&table_name, t_idx, dialect)?);
                }
            }
        }
    }

    for s_idx in &source.indexes {
        let key = s_idx.name.to_ascii_lowercase();
        if !target_idxs.contains_key(&key) {
            index_diffs.push(IndexDiffItem {
                index_name: s_idx.name.clone(),
                change: DiffChangeKind::Removed,
                source_columns: s_idx.columns.clone(),
                target_columns: Vec::new(),
                source_unique: Some(s_idx.unique),
                target_unique: None,
            });
            statements.push(build_drop_index_for_table(
                &table_name,
                &s_idx.name,
                dialect,
            )?);
        }
    }

    // 3. Compare foreign keys
    let source_fks: BTreeMap<String, &ForeignKeyMeta> = source
        .foreign_keys
        .iter()
        .map(|fk| (fk.name.to_ascii_lowercase(), fk))
        .collect();
    let target_fks: BTreeMap<String, &ForeignKeyMeta> = target
        .foreign_keys
        .iter()
        .map(|fk| (fk.name.to_ascii_lowercase(), fk))
        .collect();

    let mut foreign_key_diffs = Vec::new();
    for t_fk in &target.foreign_keys {
        let key = t_fk.name.to_ascii_lowercase();
        match source_fks.get(&key) {
            None => {
                foreign_key_diffs.push(ForeignKeyDiffItem {
                    constraint_name: t_fk.name.clone(),
                    change: DiffChangeKind::Added,
                    source_summary: None,
                    target_summary: Some(format_fk_summary(t_fk)),
                });
                emit_add_fk_sql(&table_name, t_fk, dialect, &mut statements, &mut warnings)?;
            }
            Some(s_fk) => {
                if !fk_equals(s_fk, t_fk) {
                    foreign_key_diffs.push(ForeignKeyDiffItem {
                        constraint_name: t_fk.name.clone(),
                        change: DiffChangeKind::Modified,
                        source_summary: Some(format_fk_summary(s_fk)),
                        target_summary: Some(format_fk_summary(t_fk)),
                    });
                    emit_drop_fk_sql(&table_name, s_fk, dialect, &mut statements, &mut warnings)?;
                    emit_add_fk_sql(&table_name, t_fk, dialect, &mut statements, &mut warnings)?;
                }
            }
        }
    }

    for s_fk in &source.foreign_keys {
        let key = s_fk.name.to_ascii_lowercase();
        if !target_fks.contains_key(&key) {
            foreign_key_diffs.push(ForeignKeyDiffItem {
                constraint_name: s_fk.name.clone(),
                change: DiffChangeKind::Removed,
                source_summary: Some(format_fk_summary(s_fk)),
                target_summary: None,
            });
            emit_drop_fk_sql(&table_name, s_fk, dialect, &mut statements, &mut warnings)?;
        }
    }

    let is_identical =
        column_diffs.is_empty() && index_diffs.is_empty() && foreign_key_diffs.is_empty();
    let migration_sql = if is_identical {
        format!(
            "-- No schema differences detected between `{}` and `{}`.",
            source.name, target.name
        )
    } else {
        statements.join("\n")
    };

    Ok(SchemaDiffResult {
        source_table: source.name.clone(),
        target_table: target.name.clone(),
        dialect,
        is_identical,
        column_diffs,
        index_diffs,
        foreign_key_diffs,
        migration_sql,
        warnings,
    })
}

/// Convenience helper returning strictly the migration SQL preview from `diff_table_schemas`.
pub fn build_schema_migration_sql(
    source: &TableMeta,
    target: &TableMeta,
    dialect: SqlDialect,
) -> CairnResult<String> {
    diff_table_schemas(source, target, dialect).map(|res| res.migration_sql)
}

fn build_create_table_sql(spec: &CreateTableSpec, dialect: SqlDialect) -> CairnResult<String> {
    if spec.columns.is_empty() {
        return Err(CairnError::invalid_input(
            "CREATE TABLE requires at least one column definition",
        ));
    }

    let qual_table = format_qualified_table(spec.namespace.as_deref(), &spec.table_name, dialect)?;
    let pk_cols: Vec<&ColumnDefSpec> = spec.columns.iter().filter(|c| c.primary_key).collect();
    let inline_single_pk = pk_cols.len() == 1
        && !matches!(
            dialect,
            SqlDialect::SpannerGoogleSql
                | SqlDialect::ClickHouse
                | SqlDialect::BigQuery
                | SqlDialect::Cql
        );

    let mut defs = Vec::with_capacity(spec.columns.len() + 1);
    for col in &spec.columns {
        defs.push(format!(
            "  {}",
            format_column_spec(col, dialect, inline_single_pk && col.primary_key)?
        ));
    }

    if !pk_cols.is_empty() && !inline_single_pk && dialect != SqlDialect::SpannerGoogleSql {
        let quoted_pks: Vec<String> = pk_cols
            .iter()
            .map(|c| quote_ident_segment(&c.name, dialect))
            .collect::<CairnResult<Vec<_>>>()?;
        if dialect == SqlDialect::BigQuery {
            defs.push(format!(
                "  PRIMARY KEY ({}) NOT ENFORCED",
                quoted_pks.join(", ")
            ));
        } else if dialect != SqlDialect::ClickHouse {
            defs.push(format!("  PRIMARY KEY ({})", quoted_pks.join(", ")));
        }
    }

    let if_not_exists = if spec.if_not_exists && dialect != SqlDialect::TSql {
        "IF NOT EXISTS "
    } else {
        ""
    };

    let mut sql = format!(
        "CREATE TABLE {if_not_exists}{qual_table} (\n{}\n)",
        defs.join(",\n")
    );

    match dialect {
        SqlDialect::SpannerGoogleSql => {
            let pk_list = if pk_cols.is_empty() {
                vec![quote_ident_segment(&spec.columns[0].name, dialect)?]
            } else {
                pk_cols
                    .iter()
                    .map(|c| quote_ident_segment(&c.name, dialect))
                    .collect::<CairnResult<Vec<_>>>()?
            };
            sql.push_str(&format!(" PRIMARY KEY ({});", pk_list.join(", ")));
        }
        SqlDialect::ClickHouse => {
            let order_cols = if pk_cols.is_empty() {
                vec![quote_ident_segment(&spec.columns[0].name, dialect)?]
            } else {
                pk_cols
                    .iter()
                    .map(|c| quote_ident_segment(&c.name, dialect))
                    .collect::<CairnResult<Vec<_>>>()?
            };
            sql.push_str(&format!(
                " ENGINE = MergeTree() ORDER BY ({})",
                order_cols.join(", ")
            ));
            if let Some(comment) = spec.comment.as_deref().filter(|c| !c.trim().is_empty()) {
                sql.push_str(&format!(
                    " COMMENT {}",
                    format_sql_literal(Some(comment), dialect)
                ));
            }
            sql.push(';');
        }
        SqlDialect::Mysql => {
            if let Some(comment) = spec.comment.as_deref().filter(|c| !c.trim().is_empty()) {
                sql.push_str(&format!(
                    " COMMENT={}",
                    format_sql_literal(Some(comment), dialect)
                ));
            }
            sql.push(';');
        }
        SqlDialect::Postgres => {
            sql.push(';');
            if let Some(comment) = spec.comment.as_deref().filter(|c| !c.trim().is_empty()) {
                sql.push_str(&format!(
                    "\nCOMMENT ON TABLE {qual_table} IS {};",
                    format_sql_literal(Some(comment), dialect)
                ));
            }
        }
        _ => {
            sql.push(';');
        }
    }

    Ok(sql)
}

fn build_add_column_sql(spec: &AddColumnSpec, dialect: SqlDialect) -> CairnResult<String> {
    let qual_table = format_qualified_table(spec.namespace.as_deref(), &spec.table_name, dialect)?;
    let col_def = format_column_spec(&spec.column, dialect, false)?;
    if dialect == SqlDialect::TSql {
        Ok(format!("ALTER TABLE {qual_table} ADD {col_def};"))
    } else {
        Ok(format!("ALTER TABLE {qual_table} ADD COLUMN {col_def};"))
    }
}

fn build_drop_column_sql(spec: &DropColumnSpec, dialect: SqlDialect) -> CairnResult<String> {
    let qual_table = format_qualified_table(spec.namespace.as_deref(), &spec.table_name, dialect)?;
    let q_col = quote_ident_segment(&spec.column_name, dialect)?;
    let if_exists = if spec.if_exists
        && matches!(
            dialect,
            SqlDialect::Postgres | SqlDialect::ClickHouse | SqlDialect::BigQuery
        ) {
        "IF EXISTS "
    } else {
        ""
    };
    Ok(format!(
        "ALTER TABLE {qual_table} DROP COLUMN {if_exists}{q_col};"
    ))
}

fn build_create_index_sql(spec: &CreateIndexSpec, dialect: SqlDialect) -> CairnResult<String> {
    if spec.columns.is_empty() {
        return Err(CairnError::invalid_input(
            "CREATE INDEX requires at least one column",
        ));
    }
    let qual_table = format_qualified_table(spec.namespace.as_deref(), &spec.table_name, dialect)?;
    let q_idx = quote_ident_segment(&spec.index_name, dialect)?;
    let q_cols: Vec<String> = spec
        .columns
        .iter()
        .map(|c| quote_ident_segment(c, dialect))
        .collect::<CairnResult<Vec<_>>>()?;
    let unique = if spec.unique { "UNIQUE " } else { "" };
    let if_not_exists = if spec.if_not_exists && dialect != SqlDialect::TSql {
        "IF NOT EXISTS "
    } else {
        ""
    };
    Ok(format!(
        "CREATE {unique}INDEX {if_not_exists}{q_idx} ON {qual_table} ({});",
        q_cols.join(", ")
    ))
}

fn build_drop_index_sql(spec: &DropIndexSpec, dialect: SqlDialect) -> CairnResult<String> {
    let q_idx = quote_ident_segment(&spec.index_name, dialect)?;
    let if_exists = if spec.if_exists && dialect != SqlDialect::Mysql {
        "IF EXISTS "
    } else {
        ""
    };
    match dialect {
        SqlDialect::Mysql | SqlDialect::TSql => {
            let table = spec.table_name.as_deref().ok_or_else(|| {
                CairnError::invalid_input(
                    "DROP INDEX requires table_name for MySQL and SQL Server dialects",
                )
            })?;
            let qual_table = format_qualified_table(spec.namespace.as_deref(), table, dialect)?;
            Ok(format!("DROP INDEX {if_exists}{q_idx} ON {qual_table};"))
        }
        _ => {
            let qual_idx =
                format_qualified_table(spec.namespace.as_deref(), &spec.index_name, dialect)?;
            Ok(format!("DROP INDEX {if_exists}{qual_idx};"))
        }
    }
}

fn build_truncate_table_sql(spec: &TruncateTableSpec, dialect: SqlDialect) -> CairnResult<String> {
    let qual_table = format_qualified_table(spec.namespace.as_deref(), &spec.table_name, dialect)?;
    match dialect {
        SqlDialect::Sqlite => Ok(format!("DELETE FROM {qual_table};")),
        SqlDialect::SpannerGoogleSql => Ok(format!("DELETE FROM {qual_table} WHERE TRUE;")),
        _ => Ok(format!("TRUNCATE TABLE {qual_table};")),
    }
}

fn build_drop_table_sql(spec: &DropTableSpec, dialect: SqlDialect) -> CairnResult<String> {
    let qual_table = format_qualified_table(spec.namespace.as_deref(), &spec.table_name, dialect)?;
    let if_exists = if spec.if_exists { "IF EXISTS " } else { "" };
    let cascade = if spec.cascade
        && matches!(
            dialect,
            SqlDialect::Postgres | SqlDialect::Ansi | SqlDialect::ClickHouse
        ) {
        " CASCADE"
    } else {
        ""
    };
    Ok(format!("DROP TABLE {if_exists}{qual_table}{cascade};"))
}

fn build_create_database_sql(
    spec: &CreateDatabaseSpec,
    dialect: SqlDialect,
) -> CairnResult<String> {
    if dialect == SqlDialect::Sqlite {
        return Err(CairnError::unsupported(
            "SQLite databases are file-backed; open a new SQLite file connection instead",
        ));
    }
    let q_db = quote_ident_segment(&spec.database_name, dialect)?;
    let if_not_exists = if spec.if_not_exists && dialect != SqlDialect::TSql {
        "IF NOT EXISTS "
    } else {
        ""
    };
    if dialect == SqlDialect::Cql {
        Ok(format!(
            "CREATE KEYSPACE {if_not_exists}{q_db} WITH replication = {{'class': 'SimpleStrategy', 'replication_factor': 1}};"
        ))
    } else {
        Ok(format!("CREATE DATABASE {if_not_exists}{q_db};"))
    }
}

fn format_column_spec(
    col: &ColumnDefSpec,
    dialect: SqlDialect,
    inline_pk: bool,
) -> CairnResult<String> {
    let q_name = quote_ident_segment(&col.name, dialect)?;
    let sql_type = validate_sql_type(&col.data_type)?;
    let mut parts = vec![q_name];

    if col.auto_increment && dialect == SqlDialect::Sqlite && inline_pk {
        parts.push("INTEGER".to_string());
        parts.push("PRIMARY KEY AUTOINCREMENT".to_string());
    } else {
        parts.push(sql_type.to_string());
        if col.auto_increment {
            match dialect {
                SqlDialect::Postgres => {
                    let upper = sql_type.to_ascii_uppercase();
                    if !matches!(upper.as_str(), "SERIAL" | "BIGSERIAL" | "SMALLSERIAL") {
                        parts.push("GENERATED BY DEFAULT AS IDENTITY".to_string());
                    }
                }
                SqlDialect::Mysql => parts.push("AUTO_INCREMENT".to_string()),
                SqlDialect::TSql => parts.push("IDENTITY(1,1)".to_string()),
                _ => {}
            }
        }
        if !col.nullable || inline_pk {
            parts.push("NOT NULL".to_string());
        }
        if inline_pk {
            parts.push("PRIMARY KEY".to_string());
        }
    }

    if col.unique
        && !inline_pk
        && !matches!(dialect, SqlDialect::SpannerGoogleSql | SqlDialect::Cql)
    {
        parts.push("UNIQUE".to_string());
    }

    if let Some(default_val) = col.default_value.as_deref() {
        let trimmed = default_val.trim();
        if !trimmed.is_empty() {
            let safe_default = format_safe_default(trimmed, dialect, false);
            parts.push(format!("DEFAULT {safe_default}"));
        }
    }

    if let Some(comment) = col.comment.as_deref().filter(|c| !c.trim().is_empty()) {
        if matches!(dialect, SqlDialect::Mysql | SqlDialect::ClickHouse) {
            parts.push(format!(
                "COMMENT {}",
                format_sql_literal(Some(comment), dialect)
            ));
        }
    }

    Ok(parts.join(" "))
}

fn format_meta_column_def(col: &ColumnMeta, dialect: SqlDialect) -> CairnResult<String> {
    let q_name = quote_ident_segment(&col.name, dialect)?;
    let sql_type = validate_sql_type(&col.data_type)?;
    let mut parts = vec![q_name, sql_type.to_string()];
    if !col.nullable {
        parts.push("NOT NULL".to_string());
    }
    if let Some(default_expr) = col.default_expr.as_deref() {
        let trimmed = default_expr.trim();
        if !trimmed.is_empty() {
            let safe_default = format_safe_default(trimmed, dialect, true);
            parts.push(format!("DEFAULT {safe_default}"));
        }
    }
    Ok(parts.join(" "))
}

#[allow(clippy::too_many_arguments)]
fn emit_column_modification_sql(
    table_name: &str,
    target_col: &ColumnMeta,
    type_changed: bool,
    null_changed: bool,
    default_changed: bool,
    dialect: SqlDialect,
    statements: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> CairnResult<()> {
    let q_col = quote_ident_segment(&target_col.name, dialect)?;
    let sql_type = validate_sql_type(&target_col.data_type)?;

    match dialect {
        SqlDialect::Postgres | SqlDialect::Ansi => {
            if type_changed {
                statements.push(format!(
                    "ALTER TABLE {table_name} ALTER COLUMN {q_col} TYPE {sql_type};"
                ));
            }
            if null_changed {
                if target_col.nullable {
                    statements.push(format!(
                        "ALTER TABLE {table_name} ALTER COLUMN {q_col} DROP NOT NULL;"
                    ));
                } else {
                    statements.push(format!(
                        "ALTER TABLE {table_name} ALTER COLUMN {q_col} SET NOT NULL;"
                    ));
                }
            }
            if default_changed {
                match target_col.default_expr.as_deref().map(str::trim) {
                    Some(expr) if !expr.is_empty() => {
                        let safe = format_safe_default(expr, dialect, true);
                        statements.push(format!(
                            "ALTER TABLE {table_name} ALTER COLUMN {q_col} SET DEFAULT {safe};"
                        ));
                    }
                    _ => {
                        statements.push(format!(
                            "ALTER TABLE {table_name} ALTER COLUMN {q_col} DROP DEFAULT;"
                        ));
                    }
                }
            }
        }
        SqlDialect::Mysql => {
            let mut clause = format!("ALTER TABLE {table_name} MODIFY COLUMN {q_col} {sql_type}");
            clause.push_str(if target_col.nullable {
                " NULL"
            } else {
                " NOT NULL"
            });
            if let Some(expr) = target_col.default_expr.as_deref().map(str::trim) {
                if !expr.is_empty() {
                    let safe = format_safe_default(expr, dialect, true);
                    clause.push_str(&format!(" DEFAULT {safe}"));
                }
            }
            clause.push(';');
            statements.push(clause);
        }
        SqlDialect::Sqlite => {
            statements.push(format!(
                "-- SQLite requires table rebuild to alter column {q_col} (type={sql_type}, nullable={})",
                target_col.nullable
            ));
            warnings.push(format!(
                "SQLite does not support ALTER COLUMN in place for `{}`; recreate and copy the table in a transaction.",
                target_col.name
            ));
        }
        SqlDialect::SpannerGoogleSql => {
            let not_null = if target_col.nullable { "" } else { " NOT NULL" };
            statements.push(format!(
                "ALTER TABLE {table_name} ALTER COLUMN {q_col} {sql_type}{not_null};"
            ));
            warnings.push(format!(
                "Cloud Spanner restricts in-place ALTER COLUMN on `{}` (e.g., primary key columns and incompatible type coercions are rejected by Spanner).",
                target_col.name
            ));
        }
        SqlDialect::ClickHouse => {
            statements.push(format!(
                "ALTER TABLE {table_name} MODIFY COLUMN {q_col} {sql_type};"
            ));
        }
        SqlDialect::TSql => {
            let null_clause = if target_col.nullable {
                "NULL"
            } else {
                "NOT NULL"
            };
            statements.push(format!(
                "ALTER TABLE {table_name} ALTER COLUMN {q_col} {sql_type} {null_clause};"
            ));
            if default_changed {
                warnings.push(format!(
                    "SQL Server DEFAULT constraints on `{}` require explicit named constraint drop/add.",
                    target_col.name
                ));
            }
        }
        SqlDialect::BigQuery => {
            if type_changed {
                statements.push(format!(
                    "ALTER TABLE {table_name} ALTER COLUMN {q_col} SET DATA TYPE {sql_type};"
                ));
            }
            if null_changed {
                if target_col.nullable {
                    statements.push(format!(
                        "ALTER TABLE {table_name} ALTER COLUMN {q_col} DROP NOT NULL;"
                    ));
                } else {
                    statements.push(format!(
                        "-- BigQuery does not support adding NOT NULL in place on column {q_col}"
                    ));
                    warnings.push(format!(
                        "BigQuery cannot add NOT NULL in place on existing column `{}`.",
                        target_col.name
                    ));
                }
            }
        }
        SqlDialect::Cql => {
            statements.push(format!(
                "-- CQL does not support altering column {q_col} in place (target type={sql_type})"
            ));
            warnings.push(format!(
                "Cassandra/ScyllaDB CQL does not permit altering column `{}` type in place.",
                target_col.name
            ));
        }
    }

    Ok(())
}

fn build_create_index_from_meta(
    table_name: &str,
    idx: &IndexMeta,
    dialect: SqlDialect,
) -> CairnResult<String> {
    if idx.columns.is_empty() {
        return Err(CairnError::invalid_input(format!(
            "index `{}` has no columns",
            idx.name
        )));
    }
    let q_idx = quote_ident_segment(&idx.name, dialect)?;
    let q_cols: Vec<String> = idx
        .columns
        .iter()
        .map(|c| quote_ident_segment(c, dialect))
        .collect::<CairnResult<Vec<_>>>()?;
    let unique = if idx.unique { "UNIQUE " } else { "" };
    Ok(format!(
        "CREATE {unique}INDEX {q_idx} ON {table_name} ({});",
        q_cols.join(", ")
    ))
}

fn build_drop_index_for_table(
    table_name: &str,
    index_name: &str,
    dialect: SqlDialect,
) -> CairnResult<String> {
    let q_idx = quote_ident_segment(index_name, dialect)?;
    match dialect {
        SqlDialect::Mysql | SqlDialect::TSql => Ok(format!("DROP INDEX {q_idx} ON {table_name};")),
        _ => Ok(format!("DROP INDEX IF EXISTS {q_idx};")),
    }
}

fn emit_add_fk_sql(
    table_name: &str,
    fk: &ForeignKeyMeta,
    dialect: SqlDialect,
    statements: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> CairnResult<()> {
    let q_name = quote_ident_segment(&fk.name, dialect)?;
    if dialect == SqlDialect::Sqlite {
        statements.push(format!(
            "-- SQLite requires table rebuild to add foreign key constraint {q_name}"
        ));
        warnings.push(format!(
            "SQLite cannot add foreign key `{}` with ALTER TABLE; rebuild the table in a transaction.",
            fk.name
        ));
        return Ok(());
    }
    if fk.columns.is_empty() || fk.referenced_columns.is_empty() {
        return Err(CairnError::invalid_input(format!(
            "foreign key `{}` must specify at least one local and referenced column",
            fk.name
        )));
    }
    let q_cols: Vec<String> = fk
        .columns
        .iter()
        .map(|c| quote_ident_segment(c, dialect))
        .collect::<CairnResult<Vec<_>>>()?;
    let q_ref_table = validate_qualified_ident_string(&fk.referenced_table, dialect)?;
    let q_ref_cols: Vec<String> = fk
        .referenced_columns
        .iter()
        .map(|c| quote_ident_segment(c, dialect))
        .collect::<CairnResult<Vec<_>>>()?;
    statements.push(format!(
        "ALTER TABLE {table_name} ADD CONSTRAINT {q_name} FOREIGN KEY ({}) REFERENCES {q_ref_table} ({});",
        q_cols.join(", "),
        q_ref_cols.join(", ")
    ));
    Ok(())
}

fn emit_drop_fk_sql(
    table_name: &str,
    fk: &ForeignKeyMeta,
    dialect: SqlDialect,
    statements: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> CairnResult<()> {
    let q_name = quote_ident_segment(&fk.name, dialect)?;
    match dialect {
        SqlDialect::Sqlite => {
            statements.push(format!(
                "-- SQLite requires table rebuild to drop foreign key constraint {q_name}"
            ));
            warnings.push(format!(
                "SQLite cannot drop foreign key `{}` with ALTER TABLE; rebuild the table in a transaction.",
                fk.name
            ));
        }
        SqlDialect::Mysql => {
            statements.push(format!(
                "ALTER TABLE {table_name} DROP FOREIGN KEY {q_name};"
            ));
        }
        _ => {
            statements.push(format!(
                "ALTER TABLE {table_name} DROP CONSTRAINT {q_name};"
            ));
        }
    }
    Ok(())
}

fn format_fk_summary(fk: &ForeignKeyMeta) -> String {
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
        .map(|s| s.to_string())
}

fn validate_identifier(raw: &str) -> CairnResult<&str> {
    if raw.is_empty() || raw.trim().is_empty() {
        return Err(CairnError::invalid_input(
            "SQL identifier must not be empty",
        ));
    }
    if raw.len() > MAX_IDENT_LEN {
        return Err(CairnError::invalid_input(format!(
            "SQL identifier exceeds {MAX_IDENT_LEN}-byte limit"
        )));
    }
    if raw.bytes().any(|b| b == b'\0' || b == b'\r' || b == b'\n') {
        return Err(CairnError::invalid_input(
            "SQL identifier must not contain NUL or newline characters",
        ));
    }
    Ok(raw)
}

fn quote_ident_segment(raw: &str, dialect: SqlDialect) -> CairnResult<String> {
    let valid = validate_identifier(raw)?;
    Ok(match dialect {
        SqlDialect::Mysql
        | SqlDialect::SpannerGoogleSql
        | SqlDialect::ClickHouse
        | SqlDialect::BigQuery => format!("`{}`", valid.replace('`', "``")),
        SqlDialect::TSql => format!("[{}]", valid.replace(']', "]]")),
        SqlDialect::Postgres | SqlDialect::Sqlite | SqlDialect::Ansi | SqlDialect::Cql => {
            format!("\"{}\"", valid.replace('"', "\"\""))
        }
    })
}

fn format_qualified_table(
    namespace: Option<&str>,
    table_name: &str,
    dialect: SqlDialect,
) -> CairnResult<String> {
    let q_table = quote_ident_segment(table_name, dialect)?;
    match namespace.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ns) => {
            let q_ns = quote_ident_segment(ns, dialect)?;
            Ok(format!("{q_ns}.{q_table}"))
        }
        None => Ok(q_table),
    }
}

fn validate_qualified_ident_string(raw: &str, dialect: SqlDialect) -> CairnResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "SQL table identifier must not be empty",
        ));
    }
    if trimmed.contains('.') {
        let mut parts = Vec::new();
        for seg in trimmed.split('.') {
            parts.push(quote_ident_segment(seg, dialect)?);
        }
        Ok(parts.join("."))
    } else {
        quote_ident_segment(trimmed, dialect)
    }
}

/// Strictly validate a SQL column type expression against an allowlist charset and balanced
/// delimiters to block SQL injection via `data_type` fields.
fn validate_sql_type(raw: &str) -> CairnResult<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SQL_TYPE_LEN {
        return Err(CairnError::invalid_input(format!(
            "SQL data type must be 1..={MAX_SQL_TYPE_LEN} bytes"
        )));
    }
    let first = trimmed.as_bytes()[0];
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return Err(CairnError::invalid_input(
            "SQL data type must start with an ASCII letter or underscore",
        ));
    }
    if trimmed.contains("--") || trimmed.contains("/*") || trimmed.contains("*/") {
        return Err(CairnError::invalid_input(
            "SQL data type must not contain SQL comment sequences",
        ));
    }

    let mut paren_depth = 0isize;
    let mut angle_depth = 0isize;
    let mut bracket_depth = 0isize;
    for b in trimmed.bytes() {
        let allowed = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b' ' | b'(' | b')' | b',' | b'.' | b'<' | b'>' | b'[' | b']'
            );
        if !allowed {
            return Err(CairnError::invalid_input(format!(
                "SQL data type `{trimmed}` contains disallowed characters"
            )));
        }
        match b {
            b'(' => paren_depth += 1,
            b')' => paren_depth -= 1,
            b'<' => angle_depth += 1,
            b'>' => angle_depth -= 1,
            b'[' => bracket_depth += 1,
            b']' => bracket_depth -= 1,
            _ => {}
        }
        if paren_depth < 0 || angle_depth < 0 || bracket_depth < 0 {
            return Err(CairnError::invalid_input(
                "SQL data type has unbalanced brackets or parentheses",
            ));
        }
    }

    if paren_depth != 0 || angle_depth != 0 || bracket_depth != 0 {
        return Err(CairnError::invalid_input(
            "SQL data type has unclosed brackets or parentheses",
        ));
    }

    Ok(trimmed)
}

/// Safely format a column `DEFAULT` value without allowing arbitrary raw SQL injection.
fn format_safe_default(raw: &str, dialect: SqlDialect, allow_unquote_meta: bool) -> String {
    let trimmed = raw.trim();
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
    ) {
        return upper;
    }

    if is_safe_numeric_literal(trimmed) {
        return trimmed.to_string();
    }

    if allow_unquote_meta {
        if let Some(unquoted) = unquote_simple_single_quoted_literal(trimmed) {
            return format_sql_literal(Some(&unquoted), dialect);
        }
    }

    format_sql_literal(Some(trimmed), dialect)
}

fn is_safe_numeric_literal(raw: &str) -> bool {
    let s = raw.strip_prefix('-').unwrap_or(raw);
    if s.is_empty() {
        return false;
    }
    let mut saw_dot = false;
    let mut saw_digit = false;
    for b in s.bytes() {
        if b.is_ascii_digit() {
            saw_digit = true;
        } else if b == b'.' && !saw_dot {
            saw_dot = true;
        } else {
            return false;
        }
    }
    saw_digit && !s.ends_with('.')
}

fn unquote_simple_single_quoted_literal(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
            } else {
                // Unescaped single quote inside literal => do not trust as simple literal.
                return None;
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}
