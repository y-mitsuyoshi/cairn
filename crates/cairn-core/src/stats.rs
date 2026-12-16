//! O(1)-RAM single-column projected statistics engine directly over Arrow IPC spill files.
//!
//! Uses `FileReader::try_new(file, Some(vec![column_index]))` to decode ONLY the requested
//! column without touching other columns or blocking viewport scrolling, computes Welford
//! online mean/stddev, exact-up-to-100k distinct/top-K counts with bounded Space-Saving
//! pruning (never OOMing on 1M unique UUIDs), string length stats, and boolean tallies.

use std::collections::HashMap;
use std::fmt::Write as _;

use arrow_array::{
    BooleanArray, Float32Array, Float64Array, Int16Array, Int32Array, Int64Array, Int8Array,
    LargeStringArray, StringArray, UInt16Array, UInt32Array, UInt64Array, UInt8Array,
};
use arrow_schema::DataType;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::{CairnError, CairnResult};
use crate::pager::{arrow_cell_to_text, ArrowPageHandle, ProgressiveArrowHandle};

const MAX_TRACKED_DISTINCT: usize = 100_000;
const MAX_TOP_K: usize = 100;

/// Frequency bucket for a top-K value in a column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopValueBucket {
    pub value: String,
    pub count: u64,
}

/// Summary statistics computed in a single streaming pass over one Arrow column on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnStats {
    pub column_index: usize,
    pub column_name: String,
    pub data_type: String,
    pub total_rows: u64,
    pub non_null_count: u64,
    pub null_count: u64,
    pub distinct_count: u64,
    pub distinct_is_exact: bool,
    pub min_value: Option<String>,
    pub max_value: Option<String>,
    pub numeric_sum: Option<f64>,
    pub numeric_mean: Option<f64>,
    pub numeric_stddev: Option<f64>,
    pub string_min_len: Option<usize>,
    pub string_max_len: Option<usize>,
    pub string_avg_len: Option<f64>,
    pub true_count: Option<u64>,
    pub false_count: Option<u64>,
    pub top_values: Vec<TopValueBucket>,
}

#[derive(Default)]
struct WelfordStats {
    count: u64,
    sum: f64,
    mean: f64,
    m2: f64,
}

impl WelfordStats {
    fn push(&mut self, x: f64) {
        if !x.is_finite() {
            return;
        }
        self.count += 1;
        self.sum += x;
        let delta = x - self.mean;
        self.mean += delta / (self.count as f64);
        let delta2 = x - self.mean;
        self.m2 += delta * delta2;
    }

    fn finish(&self) -> (Option<f64>, Option<f64>, Option<f64>) {
        if self.count == 0 {
            return (None, None, None);
        }
        let variance = if self.count > 1 {
            (self.m2 / (self.count as f64)).max(0.0)
        } else {
            0.0
        };
        let sum = if self.sum.is_finite() {
            Some(self.sum)
        } else {
            None
        };
        let mean = if self.mean.is_finite() {
            Some(self.mean)
        } else {
            None
        };
        let stddev = variance.sqrt();
        let stddev_opt = if stddev.is_finite() {
            Some(stddev)
        } else {
            None
        };
        (sum, mean, stddev_opt)
    }
}

struct BoundedFrequencyTracker {
    counts: HashMap<String, u64>,
    exact: bool,
    observed_distinct_estimate: u64,
}

impl BoundedFrequencyTracker {
    fn new() -> Self {
        Self {
            counts: HashMap::new(),
            exact: true,
            observed_distinct_estimate: 0,
        }
    }

    fn record(&mut self, value: &str) {
        if let Some(entry) = self.counts.get_mut(value) {
            *entry = entry.saturating_add(1);
            return;
        }

        if self.counts.len() >= MAX_TRACKED_DISTINCT {
            self.exact = false;
            self.prune_for_capacity();
        }

        self.observed_distinct_estimate = self.observed_distinct_estimate.saturating_add(1);
        self.counts.insert(value.to_string(), 1);
    }

    fn prune_for_capacity(&mut self) {
        // Batch-evict low-frequency entries in O(N) so 1,000,000 unique UUIDs stay strictly
        // bounded in RAM with guaranteed linear progress regardless of count distribution.
        let target = MAX_TRACKED_DISTINCT / 2;
        if let Some(&min_count) = self.counts.values().min() {
            self.counts.retain(|_, c| *c > min_count);
        }
        if self.counts.len() > target {
            let mut freqs: Vec<u64> = self.counts.values().copied().collect();
            let mid = freqs.len().saturating_sub(target);
            if mid < freqs.len() {
                let (_, &mut cutoff, _) = freqs.select_nth_unstable(mid);
                self.counts.retain(|_, c| *c > cutoff);
            }
        }
    }

    fn distinct_summary(&self, non_null_count: u64) -> (u64, bool) {
        if self.exact {
            (self.counts.len() as u64, true)
        } else {
            (
                self.observed_distinct_estimate
                    .max(self.counts.len() as u64)
                    .min(non_null_count),
                false,
            )
        }
    }

    fn top_k(self, k: usize) -> Vec<TopValueBucket> {
        if k == 0 || self.counts.is_empty() {
            return Vec::new();
        }
        let capped = k.min(MAX_TOP_K);
        let mut entries: Vec<(String, u64)> = self.counts.into_iter().collect();
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        entries.truncate(capped);
        entries
            .into_iter()
            .map(|(value, count)| TopValueBucket { value, count })
            .collect()
    }
}

enum MinMaxTracker {
    Signed(Option<(i64, i64)>),
    Unsigned(Option<(u64, u64)>),
    Float(Option<(f64, f64)>),
    Lexicographic(Option<(String, String)>),
}

impl MinMaxTracker {
    fn for_type(dt: &DataType) -> Self {
        match dt {
            DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64 => {
                Self::Signed(None)
            }
            DataType::UInt8 | DataType::UInt16 | DataType::UInt32 | DataType::UInt64 => {
                Self::Unsigned(None)
            }
            DataType::Float32 | DataType::Float64 => Self::Float(None),
            _ => Self::Lexicographic(None),
        }
    }

    fn push_i64(&mut self, v: i64) {
        if let Self::Signed(slot) = self {
            *slot = Some(match *slot {
                Some((mn, mx)) => (mn.min(v), mx.max(v)),
                None => (v, v),
            });
        }
    }

    fn push_u64(&mut self, v: u64) {
        if let Self::Unsigned(slot) = self {
            *slot = Some(match *slot {
                Some((mn, mx)) => (mn.min(v), mx.max(v)),
                None => (v, v),
            });
        }
    }

    fn push_f64(&mut self, v: f64) {
        if !v.is_finite() {
            return;
        }
        if let Self::Float(slot) = self {
            *slot = Some(match *slot {
                Some((mn, mx)) => (mn.min(v), mx.max(v)),
                None => (v, v),
            });
        }
    }

    fn push_text(&mut self, s: &str) {
        if let Self::Lexicographic(slot) = self {
            match slot {
                Some((mn, mx)) => {
                    if s < mn.as_str() {
                        *mn = s.to_string();
                    }
                    if s > mx.as_str() {
                        *mx = s.to_string();
                    }
                }
                None => {
                    *slot = Some((s.to_string(), s.to_string()));
                }
            }
        }
    }

    fn finish(self) -> (Option<String>, Option<String>) {
        match self {
            Self::Signed(Some((mn, mx))) => (Some(mn.to_string()), Some(mx.to_string())),
            Self::Unsigned(Some((mn, mx))) => (Some(mn.to_string()), Some(mx.to_string())),
            Self::Float(Some((mn, mx))) => (Some(mn.to_string()), Some(mx.to_string())),
            Self::Lexicographic(Some((mn, mx))) => (Some(mn), Some(mx)),
            _ => (None, None),
        }
    }
}

impl ArrowPageHandle {
    /// Compute comprehensive single-column summary statistics in a single O(1)-RAM projected
    /// pass directly over the Arrow IPC spill file on disk.
    pub fn compute_column_stats(
        &self,
        column_index: usize,
        top_k: usize,
        cancel: &CancellationToken,
    ) -> CairnResult<ColumnStats> {
        compute_column_stats_over_handles(
            &self.schema,
            std::slice::from_ref(&self),
            column_index,
            top_k,
            cancel,
        )
    }
}

impl ProgressiveArrowHandle {
    /// Compute comprehensive single-column summary statistics across all finalized segments
    /// once streaming completes.
    pub fn compute_column_stats(
        &self,
        column_index: usize,
        top_k: usize,
        cancel: &CancellationToken,
    ) -> CairnResult<ColumnStats> {
        let (schema, segments) = self.snapshot_for_stats()?;
        let refs: Vec<&ArrowPageHandle> = segments.iter().map(std::sync::Arc::as_ref).collect();
        compute_column_stats_over_handles(&schema, &refs, column_index, top_k, cancel)
    }
}

fn compute_column_stats_over_handles(
    schema: &arrow_schema::SchemaRef,
    handles: &[&ArrowPageHandle],
    column_index: usize,
    top_k: usize,
    cancel: &CancellationToken,
) -> CairnResult<ColumnStats> {
    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }

    let field = schema.fields().get(column_index).ok_or_else(|| {
        CairnError::invalid_input(format!(
            "column index {column_index} out of bounds (schema has {} columns)",
            schema.fields().len()
        ))
    })?;

    let column_name = field.name().clone();
    let data_type_enum = field.data_type().clone();
    let data_type = format!("{data_type_enum:?}");

    let mut total_rows: u64 = 0;
    let mut non_null_count: u64 = 0;
    let mut null_count: u64 = 0;
    let mut freq = BoundedFrequencyTracker::new();
    let mut min_max = MinMaxTracker::for_type(&data_type_enum);
    let mut welford = WelfordStats::default();

    let is_string_col = matches!(data_type_enum, DataType::Utf8 | DataType::LargeUtf8);
    let is_bool_col = matches!(data_type_enum, DataType::Boolean);
    let mut str_min_len: Option<usize> = None;
    let mut str_max_len: Option<usize> = None;
    let mut str_total_len: u128 = 0;
    let mut str_count: u64 = 0;
    let mut true_count: u64 = 0;
    let mut false_count: u64 = 0;
    let mut fmt_scratch = String::with_capacity(32);

    for handle in handles {
        if !handle.has_batches() {
            continue;
        }
        let reader = handle.open_projected_reader(column_index)?;
        for batch_res in reader {
            if cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let batch = batch_res?;
            let col = batch.column(0).as_ref();
            let n = batch.num_rows();
            total_rows = total_rows.saturating_add(n as u64);

            for row_idx in 0..n {
                if row_idx % 1024 == 0 && cancel.is_cancelled() {
                    return Err(CairnError::Cancelled);
                }
                if col.is_null(row_idx) {
                    null_count = null_count.saturating_add(1);
                    continue;
                }
                non_null_count = non_null_count.saturating_add(1);

                // If the session schema widened this column to Utf8 across dynamic-affinity
                // segments, treat earlier narrower segments uniformly as text strings.
                if is_string_col && !matches!(col.data_type(), DataType::Utf8 | DataType::LargeUtf8)
                {
                    if let Some(s) = arrow_cell_to_text(col, row_idx) {
                        let char_len = s.chars().count();
                        str_min_len = Some(str_min_len.map_or(char_len, |m| m.min(char_len)));
                        str_max_len = Some(str_max_len.map_or(char_len, |m| m.max(char_len)));
                        str_total_len += char_len as u128;
                        str_count += 1;
                        min_max.push_text(&s);
                        freq.record(&s);
                    }
                    continue;
                }

                match col.data_type() {
                    DataType::Boolean => {
                        if let Some(a) = col.as_any().downcast_ref::<BooleanArray>() {
                            let b = a.value(row_idx);
                            if b {
                                true_count = true_count.saturating_add(1);
                            } else {
                                false_count = false_count.saturating_add(1);
                            }
                            let s = if b { "true" } else { "false" };
                            min_max.push_text(s);
                            freq.record(s);
                        }
                    }
                    DataType::Int8 => {
                        if let Some(a) = col.as_any().downcast_ref::<Int8Array>() {
                            let v = i64::from(a.value(row_idx));
                            min_max.push_i64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::Int16 => {
                        if let Some(a) = col.as_any().downcast_ref::<Int16Array>() {
                            let v = i64::from(a.value(row_idx));
                            min_max.push_i64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::Int32 => {
                        if let Some(a) = col.as_any().downcast_ref::<Int32Array>() {
                            let v = i64::from(a.value(row_idx));
                            min_max.push_i64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::Int64 => {
                        if let Some(a) = col.as_any().downcast_ref::<Int64Array>() {
                            let v = a.value(row_idx);
                            min_max.push_i64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::UInt8 => {
                        if let Some(a) = col.as_any().downcast_ref::<UInt8Array>() {
                            let v = u64::from(a.value(row_idx));
                            min_max.push_u64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::UInt16 => {
                        if let Some(a) = col.as_any().downcast_ref::<UInt16Array>() {
                            let v = u64::from(a.value(row_idx));
                            min_max.push_u64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::UInt32 => {
                        if let Some(a) = col.as_any().downcast_ref::<UInt32Array>() {
                            let v = u64::from(a.value(row_idx));
                            min_max.push_u64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::UInt64 => {
                        if let Some(a) = col.as_any().downcast_ref::<UInt64Array>() {
                            let v = a.value(row_idx);
                            min_max.push_u64(v);
                            welford.push(v as f64);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::Float32 => {
                        if let Some(a) = col.as_any().downcast_ref::<Float32Array>() {
                            let raw_f32 = a.value(row_idx);
                            let v = f64::from(raw_f32);
                            min_max.push_f64(v);
                            welford.push(v);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{raw_f32}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::Float64 => {
                        if let Some(a) = col.as_any().downcast_ref::<Float64Array>() {
                            let v = a.value(row_idx);
                            min_max.push_f64(v);
                            welford.push(v);
                            fmt_scratch.clear();
                            let _ = write!(&mut fmt_scratch, "{v}");
                            freq.record(&fmt_scratch);
                        }
                    }
                    DataType::Utf8 => {
                        if let Some(a) = col.as_any().downcast_ref::<StringArray>() {
                            let s = a.value(row_idx);
                            let char_len = s.chars().count();
                            str_min_len = Some(str_min_len.map_or(char_len, |m| m.min(char_len)));
                            str_max_len = Some(str_max_len.map_or(char_len, |m| m.max(char_len)));
                            str_total_len += char_len as u128;
                            str_count += 1;
                            min_max.push_text(s);
                            freq.record(s);
                        }
                    }
                    DataType::LargeUtf8 => {
                        if let Some(a) = col.as_any().downcast_ref::<LargeStringArray>() {
                            let s = a.value(row_idx);
                            let char_len = s.chars().count();
                            str_min_len = Some(str_min_len.map_or(char_len, |m| m.min(char_len)));
                            str_max_len = Some(str_max_len.map_or(char_len, |m| m.max(char_len)));
                            str_total_len += char_len as u128;
                            str_count += 1;
                            min_max.push_text(s);
                            freq.record(s);
                        }
                    }
                    _ => {
                        if let Some(text) = arrow_cell_to_text(col, row_idx) {
                            min_max.push_text(&text);
                            freq.record(&text);
                        }
                    }
                }
            }
        }
    }

    let (distinct_count, distinct_is_exact) = freq.distinct_summary(non_null_count);
    let top_values = freq.top_k(top_k);
    let (min_value, max_value) = min_max.finish();
    let (numeric_sum, numeric_mean, numeric_stddev) = welford.finish();
    let string_avg_len = if is_string_col && str_count > 0 {
        Some((str_total_len as f64) / (str_count as f64))
    } else {
        None
    };

    Ok(ColumnStats {
        column_index,
        column_name,
        data_type,
        total_rows,
        non_null_count,
        null_count,
        distinct_count,
        distinct_is_exact,
        min_value,
        max_value,
        numeric_sum,
        numeric_mean,
        numeric_stddev,
        string_min_len: if is_string_col { str_min_len } else { None },
        string_max_len: if is_string_col { str_max_len } else { None },
        string_avg_len,
        true_count: if is_bool_col { Some(true_count) } else { None },
        false_count: if is_bool_col { Some(false_count) } else { None },
        top_values,
    })
}
