//! Checked CPU utilization values, pure `/proc/stat` parsing, and deltas.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

/// A finite package or per-core CPU utilization percentage in `[0, 100]`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct CpuUtilization(f64);

impl CpuUtilization {
    /// Creates a checked utilization percentage.
    ///
    /// Negative zero is canonicalized to positive zero so display and hashing
    /// layers do not preserve a meaningless sign.
    ///
    /// # Errors
    ///
    /// Returns [`CpuUtilizationError::NonFinite`] for NaN or infinity and
    /// [`CpuUtilizationError::OutOfRange`] outside 0–100% inclusive.
    pub fn new(value: f64) -> Result<Self, CpuUtilizationError> {
        if !value.is_finite() {
            return Err(CpuUtilizationError::NonFinite);
        }
        if !(0.0..=100.0).contains(&value) {
            return Err(CpuUtilizationError::OutOfRange);
        }

        let canonical = if value == 0.0 { 0.0 } else { value };
        Ok(Self(canonical))
    }

    /// Returns the calculation value without display rounding.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl fmt::Display for CpuUtilization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}%", self.0)
    }
}

/// Failure to construct a CPU utilization percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuUtilizationError {
    /// The input was NaN or positive/negative infinity.
    NonFinite,
    /// The finite input was below 0% or above 100%.
    OutOfRange,
}

impl fmt::Display for CpuUtilizationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite => formatter.write_str("CPU utilization must be finite"),
            Self::OutOfRange => formatter.write_str("CPU utilization must be between 0% and 100%"),
        }
    }
}

impl Error for CpuUtilizationError {}

/// The aggregate counters needed to calculate CPU utilization.
///
/// Linux reports `guest` and `guest_nice` after `steal`; they are already
/// included in `user` and `nice`, so they are deliberately excluded from the
/// total to avoid counting guest execution twice. Idle time is `idle +
/// iowait`, matching the kernel's conventional utilization calculation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuCounters {
    total: u64,
    idle: u64,
}

impl CpuCounters {
    /// Returns total non-guest CPU time.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.total
    }

    /// Returns idle time, including iowait when it was reported.
    #[must_use]
    pub const fn idle(self) -> u64 {
        self.idle
    }
}

/// One parsed, internally consistent `/proc/stat` CPU sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuSnapshot {
    aggregate: CpuCounters,
    cores: BTreeMap<u32, CpuCounters>,
}

impl CpuSnapshot {
    /// Returns the mandatory aggregate CPU counters.
    #[must_use]
    pub const fn aggregate(&self) -> CpuCounters {
        self.aggregate
    }

    /// Returns counters keyed by Linux logical CPU number.
    #[must_use]
    pub const fn cores(&self) -> &BTreeMap<u32, CpuCounters> {
        &self.cores
    }
}

/// A parsed CPU-statistics failure with no fallback value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpuParseError {
    /// `/proc/stat` is treated as UTF-8/ASCII; malformed bytes are rejected.
    InvalidUtf8 { offset: usize },
    /// A record beginning with `cpu` is not a canonical aggregate/core name.
    MalformedCpuName { line: usize, name: String },
    /// A CPU line has fewer than user, nice, system, and idle counters.
    TooFewCounters {
        line: usize,
        record: String,
        actual: usize,
    },
    /// A CPU counter is not canonical unsigned decimal text or exceeds `u64`.
    InvalidCounter {
        line: usize,
        record: String,
        value: String,
    },
    /// Calculating total or idle time would exceed `u64`.
    CounterOverflow { line: usize, record: String },
    /// The input contains more than one aggregate line.
    DuplicateAggregate {
        first_line: usize,
        duplicate_line: usize,
    },
    /// The input contains more than one line for a logical CPU.
    DuplicateCore {
        core: u32,
        first_line: usize,
        duplicate_line: usize,
    },
    /// No valid aggregate CPU record was present.
    MissingAggregate,
}

impl CpuParseError {
    /// Returns the source line when the error is tied to a text record.
    #[must_use]
    pub const fn line(&self) -> Option<usize> {
        match self {
            Self::InvalidUtf8 { .. } | Self::MissingAggregate => None,
            Self::MalformedCpuName { line, .. }
            | Self::TooFewCounters { line, .. }
            | Self::InvalidCounter { line, .. }
            | Self::CounterOverflow { line, .. } => Some(*line),
            Self::DuplicateAggregate { duplicate_line, .. }
            | Self::DuplicateCore { duplicate_line, .. } => Some(*duplicate_line),
        }
    }
}

impl fmt::Display for CpuParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8 { offset } => {
                write!(formatter, "/proc/stat input is not UTF-8 at byte {offset}")
            }
            Self::MalformedCpuName { line, name } => {
                write!(
                    formatter,
                    "CPU record name `{name}` is malformed on line {line}"
                )
            }
            Self::TooFewCounters {
                line,
                record,
                actual,
            } => write!(
                formatter,
                "CPU record `{record}` on line {line} has {actual} counters; expected at least 4"
            ),
            Self::InvalidCounter {
                line,
                record,
                value,
            } => write!(
                formatter,
                "CPU record `{record}` on line {line} has invalid counter `{value}`"
            ),
            Self::CounterOverflow { line, record } => write!(
                formatter,
                "CPU record `{record}` on line {line} overflows total or idle time"
            ),
            Self::DuplicateAggregate {
                first_line,
                duplicate_line,
            } => write!(
                formatter,
                "duplicate aggregate CPU record on line {duplicate_line}; first appeared on line {first_line}"
            ),
            Self::DuplicateCore {
                core,
                first_line,
                duplicate_line,
            } => write!(
                formatter,
                "duplicate CPU core {core} record on line {duplicate_line}; first appeared on line {first_line}"
            ),
            Self::MissingAggregate => formatter.write_str("/proc/stat has no aggregate CPU record"),
        }
    }
}

impl Error for CpuParseError {}

/// Parses CPU records from a provided `/proc/stat` byte snapshot.
///
/// This function is intentionally pure: callers own file access and pass the
/// captured bytes here. All bytes must be valid UTF-8 (Linux's generated
/// `/proc/stat` text is ASCII); even a malformed unrelated record is rejected
/// rather than being silently ignored.
///
/// # Errors
///
/// Returns [`CpuParseError`] for invalid text, CPU records, duplicate records,
/// missing aggregate data, or arithmetic overflow.
pub fn parse_proc_stat(input: &[u8]) -> Result<CpuSnapshot, CpuParseError> {
    let text = std::str::from_utf8(input).map_err(|error| CpuParseError::InvalidUtf8 {
        offset: error.valid_up_to(),
    })?;
    let mut aggregate = None;
    let mut aggregate_line = None;
    let mut cores = BTreeMap::new();
    let mut core_lines = BTreeMap::new();

    for (zero_based_line, line) in text.lines().enumerate() {
        let line_number = zero_based_line + 1;
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else {
            continue;
        };
        if !name.starts_with("cpu") {
            continue;
        }

        let core = parse_cpu_record_name(name, line_number)?;
        let fields = fields.collect::<Vec<_>>();
        let counters = parse_counters(name, line_number, &fields)?;
        match core {
            None => {
                if let Some(first_line) = aggregate_line {
                    return Err(CpuParseError::DuplicateAggregate {
                        first_line,
                        duplicate_line: line_number,
                    });
                }
                aggregate = Some(counters);
                aggregate_line = Some(line_number);
            }
            Some(core) => {
                if let Some(first_line) = core_lines.insert(core, line_number) {
                    return Err(CpuParseError::DuplicateCore {
                        core,
                        first_line,
                        duplicate_line: line_number,
                    });
                }
                cores.insert(core, counters);
            }
        }
    }

    let Some(aggregate) = aggregate else {
        return Err(CpuParseError::MissingAggregate);
    };
    Ok(CpuSnapshot { aggregate, cores })
}

fn parse_cpu_record_name(name: &str, line: usize) -> Result<Option<u32>, CpuParseError> {
    if name == "cpu" {
        return Ok(None);
    }
    // `parse_proc_stat` calls this only after `starts_with("cpu")`, and the
    // aggregate return above excludes the only zero-length suffix.
    let suffix = &name["cpu".len()..];
    if !suffix.bytes().all(|byte| byte.is_ascii_digit())
        || (suffix.len() > 1 && suffix.starts_with('0'))
    {
        return Err(CpuParseError::MalformedCpuName {
            line,
            name: name.to_owned(),
        });
    }
    suffix
        .parse()
        .map(Some)
        .map_err(|_| CpuParseError::MalformedCpuName {
            line,
            name: name.to_owned(),
        })
}

fn parse_counters(
    record: &str,
    line: usize,
    fields: &[&str],
) -> Result<CpuCounters, CpuParseError> {
    if fields.len() < 4 {
        return Err(CpuParseError::TooFewCounters {
            line,
            record: record.to_owned(),
            actual: fields.len(),
        });
    }
    let counters = fields
        .iter()
        .map(|value| parse_counter(value, record, line))
        .collect::<Result<Vec<_>, _>>()?;
    let idle = counters[3]
        .checked_add(*counters.get(4).unwrap_or(&0))
        .ok_or_else(|| CpuParseError::CounterOverflow {
            line,
            record: record.to_owned(),
        })?;
    let total = counters
        .iter()
        .take(8)
        .try_fold(0_u64, |total, counter| total.checked_add(*counter))
        .ok_or_else(|| CpuParseError::CounterOverflow {
            line,
            record: record.to_owned(),
        })?;
    Ok(CpuCounters { total, idle })
}

fn parse_counter(value: &str, record: &str, line: usize) -> Result<u64, CpuParseError> {
    // `split_whitespace` never yields an empty field.
    let valid_syntax = value.bytes().all(|byte| byte.is_ascii_digit())
        && (value.len() == 1 || !value.starts_with('0'));
    if !valid_syntax {
        return Err(CpuParseError::InvalidCounter {
            line,
            record: record.to_owned(),
            value: value.to_owned(),
        });
    }
    value.parse().map_err(|_| CpuParseError::InvalidCounter {
        line,
        record: record.to_owned(),
        value: value.to_owned(),
    })
}

/// Utilization deltas for one aggregate/core snapshot pair.
#[derive(Debug, Clone, PartialEq)]
pub struct CpuUtilizationDeltas {
    aggregate: Option<CpuUtilization>,
    cores: BTreeMap<u32, CpuUtilization>,
}

impl CpuUtilizationDeltas {
    /// Returns aggregate utilization, or `None` for the first sample.
    #[must_use]
    pub const fn aggregate(&self) -> Option<CpuUtilization> {
        self.aggregate
    }

    /// Returns only cores present in both samples.
    #[must_use]
    pub const fn cores(&self) -> &BTreeMap<u32, CpuUtilization> {
        &self.cores
    }
}

/// Why a total/idle counter pair cannot produce a trustworthy delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpuCounterDeltaError {
    /// The total counter moved backward, as after reset or wraparound.
    TotalDecreased { previous: u64, current: u64 },
    /// The idle counter moved backward, as after reset or wraparound.
    IdleDecreased { previous: u64, current: u64 },
    /// Idle advanced farther than total time, so the pair is contradictory.
    IdleExceedsTotalDelta { total_delta: u64, idle_delta: u64 },
    /// Checked utilization construction unexpectedly rejected the arithmetic.
    InvalidUtilization(CpuUtilizationError),
}

impl fmt::Display for CpuCounterDeltaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TotalDecreased { previous, current } => write!(
                formatter,
                "total CPU counter decreased from {previous} to {current}"
            ),
            Self::IdleDecreased { previous, current } => write!(
                formatter,
                "idle CPU counter decreased from {previous} to {current}"
            ),
            Self::IdleExceedsTotalDelta {
                total_delta,
                idle_delta,
            } => write!(
                formatter,
                "idle CPU delta {idle_delta} exceeds total CPU delta {total_delta}"
            ),
            Self::InvalidUtilization(error) => {
                write!(formatter, "invalid CPU utilization: {error}")
            }
        }
    }
}

impl Error for CpuCounterDeltaError {}

/// A delta failure preserving whether aggregate or a particular core failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpuDeltaError {
    /// The aggregate counter pair cannot yield a trustworthy utilization.
    Aggregate(CpuCounterDeltaError),
    /// A paired logical CPU cannot yield a trustworthy utilization.
    Core {
        core: u32,
        source: CpuCounterDeltaError,
    },
}

impl fmt::Display for CpuDeltaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aggregate(source) => write!(formatter, "aggregate CPU delta failed: {source}"),
            Self::Core { core, source } => {
                write!(formatter, "CPU core {core} delta failed: {source}")
            }
        }
    }
}

impl Error for CpuDeltaError {}

/// Calculates utilization from typed CPU snapshots without reading `/proc`.
///
/// The first sample has no delta. Hot-added or removed cores are omitted until
/// a later sample provides a same-core counter pair; any aggregate or paired
/// core failure rejects the whole result rather than yielding a plausible
/// partial value.
///
/// # Errors
///
/// Returns [`CpuDeltaError`] when an aggregate or paired core counter reset,
/// wraps, or otherwise forms an inconsistent utilization calculation.
pub fn cpu_utilization_deltas(
    previous: Option<&CpuSnapshot>,
    current: &CpuSnapshot,
) -> Result<CpuUtilizationDeltas, CpuDeltaError> {
    let Some(previous) = previous else {
        return Ok(CpuUtilizationDeltas {
            aggregate: None,
            cores: BTreeMap::new(),
        });
    };
    let aggregate = utilization_delta(previous.aggregate, current.aggregate)
        .map_err(CpuDeltaError::Aggregate)?;
    let mut cores = BTreeMap::new();
    for (&core, current_counters) in &current.cores {
        let Some(previous_counters) = previous.cores.get(&core) else {
            continue;
        };
        let utilization = utilization_delta(*previous_counters, *current_counters)
            .map_err(|source| CpuDeltaError::Core { core, source })?;
        cores.insert(core, utilization);
    }
    Ok(CpuUtilizationDeltas {
        aggregate: Some(aggregate),
        cores,
    })
}

#[allow(
    clippy::cast_precision_loss,
    reason = "CpuUtilization is intentionally f64; conversion can only round a bounded ratio"
)]
fn utilization_delta(
    previous: CpuCounters,
    current: CpuCounters,
) -> Result<CpuUtilization, CpuCounterDeltaError> {
    let total_delta =
        current
            .total
            .checked_sub(previous.total)
            .ok_or(CpuCounterDeltaError::TotalDecreased {
                previous: previous.total,
                current: current.total,
            })?;
    let idle_delta =
        current
            .idle
            .checked_sub(previous.idle)
            .ok_or(CpuCounterDeltaError::IdleDecreased {
                previous: previous.idle,
                current: current.idle,
            })?;
    if idle_delta > total_delta {
        return Err(CpuCounterDeltaError::IdleExceedsTotalDelta {
            total_delta,
            idle_delta,
        });
    }
    if total_delta == 0 {
        return Ok(CpuUtilization::new(0.0).expect("zero utilization is valid"));
    }
    let busy_delta = total_delta - idle_delta;
    CpuUtilization::new((busy_delta as f64 / total_delta as f64) * 100.0)
        .map_err(CpuCounterDeltaError::InvalidUtilization)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utilization_accepts_and_orders_finite_percentages() {
        let idle = CpuUtilization::new(0.0).expect("zero is valid");
        let busy = CpuUtilization::new(20.25).expect("fractional values are valid");
        let saturated = CpuUtilization::new(100.0).expect("100 percent is valid");

        assert_eq!(idle.get().to_bits(), 0.0_f64.to_bits());
        assert_eq!(busy.get().to_bits(), 20.25_f64.to_bits());
        assert_eq!(saturated.get().to_bits(), 100.0_f64.to_bits());
        assert!(idle < busy);
        assert!(busy < saturated);
    }

    #[test]
    fn utilization_canonicalizes_negative_zero() {
        let utilization = CpuUtilization::new(-0.0).expect("negative zero is zero");

        assert!(utilization.get().is_sign_positive());
    }

    #[test]
    fn utilization_rejects_non_finite_values() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                CpuUtilization::new(value),
                Err(CpuUtilizationError::NonFinite)
            );
        }
    }

    #[test]
    fn utilization_rejects_values_outside_percent_bounds() {
        let immediately_above_100 = f64::from_bits(100.0_f64.to_bits() + 1);

        for value in [-f64::EPSILON, immediately_above_100] {
            assert_eq!(
                CpuUtilization::new(value),
                Err(CpuUtilizationError::OutOfRange)
            );
        }
    }

    #[test]
    fn utilization_display_is_separate_from_its_calculation_value() {
        let utilization = CpuUtilization::new(20.25).unwrap();

        assert_eq!(utilization.to_string(), "20.25%");
        assert_eq!(utilization.get().to_bits(), 20.25_f64.to_bits());
    }

    #[test]
    fn utilization_errors_have_stable_messages() {
        assert_eq!(
            CpuUtilizationError::NonFinite.to_string(),
            "CPU utilization must be finite"
        );
        assert_eq!(
            CpuUtilizationError::OutOfRange.to_string(),
            "CPU utilization must be between 0% and 100%"
        );
    }
}

#[cfg(test)]
mod proc_stat_tests {
    use super::*;

    fn parse(input: &str) -> CpuSnapshot {
        parse_proc_stat(input.as_bytes()).expect("fixture must parse")
    }

    fn utilization(previous: &str, current: &str) -> CpuUtilizationDeltas {
        cpu_utilization_deltas(Some(&parse(previous)), &parse(current))
            .expect("fixture delta must be consistent")
    }

    #[test]
    fn parses_minimum_aggregate_and_per_core_fields_and_ignores_unrelated_records() {
        let snapshot = parse(
            "\n\
             intr 7 8 9\n\
             cpu 1 2 3 4\n\
             ctxt 99\n\
             cpu0 5 6 7 8\n\
             procs_running 1\n",
        );

        assert_eq!(snapshot.aggregate().idle(), 4);
        assert_eq!(snapshot.aggregate().total(), 10);
        assert_eq!(snapshot.cores()[&0].idle(), 8);
        assert_eq!(snapshot.cores()[&0].total(), 26);
    }

    #[test]
    fn accepts_whitespace_large_counters_and_extended_numeric_fields() {
        let snapshot = parse(
            "\t cpu\t18446744073709551615 0 0 0 0 0 0 0 0 0 77 \n\
             \t cpu12 10 20 30 40 50 60 70 80 90 100 110\n",
        );

        assert_eq!(snapshot.aggregate().total(), u64::MAX);
        assert_eq!(snapshot.aggregate().idle(), 0);
        assert_eq!(snapshot.cores()[&12].total(), 360);
        assert_eq!(snapshot.cores()[&12].idle(), 90);
    }

    #[test]
    fn idle_includes_iowait_and_total_excludes_guest_counters() {
        let snapshot = parse("cpu 10 20 30 40 50 60 70 80 90 100\n");

        assert_eq!(snapshot.aggregate().idle(), 90);
        assert_eq!(snapshot.aggregate().total(), 360);
    }

    #[test]
    fn rejects_malformed_cpu_names_and_counter_values_with_line_context() {
        for (input, expected_line) in [
            ("cpux 1 2 3 4\n", 1),
            ("cpu-1 1 2 3 4\n", 1),
            ("cpu01 1 2 3 4\n", 1),
            ("cpu 1 2 nope 4\n", 1),
            ("cpu 1 2 +3 4\n", 1),
            ("cpu 1 2 03 4\n", 1),
            ("cpu0 1 2 3\n", 1),
        ] {
            let error =
                parse_proc_stat(input.as_bytes()).expect_err("malformed CPU record must fail");
            assert_eq!(error.line(), Some(expected_line));
            assert!(error.to_string().contains("CPU"));
        }
    }

    #[test]
    fn rejects_duplicate_and_missing_aggregate_or_core_records_without_fallback() {
        assert!(matches!(
            parse_proc_stat(b"cpu 1 2 3 4\ncpu 5 6 7 8\n"),
            Err(CpuParseError::DuplicateAggregate { .. })
        ));
        assert!(matches!(
            parse_proc_stat(b"cpu 1 2 3 4\ncpu0 1 2 3 4\ncpu0 5 6 7 8\n"),
            Err(CpuParseError::DuplicateCore { core: 0, .. })
        ));
        assert!(matches!(
            parse_proc_stat(b"cpu0 1 2 3 4\n"),
            Err(CpuParseError::MissingAggregate)
        ));
    }

    #[test]
    fn rejects_non_utf8_input_including_unrelated_records() {
        assert!(matches!(
            parse_proc_stat(b"cpu 1 2 3 4\nintr \xff\n"),
            Err(CpuParseError::InvalidUtf8 { .. })
        ));
    }

    #[test]
    fn rejects_cpu_index_counter_and_arithmetic_overflow_without_a_plausible_snapshot() {
        for input in [
            "cpu4294967296 1 2 3 4\n",
            "cpu 18446744073709551616 0 0 0\n",
            "cpu 0 0 0 18446744073709551615 1\n",
            "cpu 18446744073709551615 1 0 0\n",
        ] {
            assert!(parse_proc_stat(input.as_bytes()).is_err());
        }
    }

    #[test]
    fn parse_errors_have_stable_contextual_messages_and_line_policy() {
        let errors = [
            CpuParseError::InvalidUtf8 { offset: 9 },
            CpuParseError::MalformedCpuName {
                line: 2,
                name: "cpux".into(),
            },
            CpuParseError::TooFewCounters {
                line: 3,
                record: "cpu0".into(),
                actual: 2,
            },
            CpuParseError::InvalidCounter {
                line: 4,
                record: "cpu".into(),
                value: "bad".into(),
            },
            CpuParseError::CounterOverflow {
                line: 5,
                record: "cpu1".into(),
            },
            CpuParseError::DuplicateAggregate {
                first_line: 6,
                duplicate_line: 7,
            },
            CpuParseError::DuplicateCore {
                core: 8,
                first_line: 9,
                duplicate_line: 10,
            },
            CpuParseError::MissingAggregate,
        ];
        let expected_lines = [
            None,
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(7),
            Some(10),
            None,
        ];

        for (error, expected_line) in errors.iter().zip(expected_lines) {
            assert_eq!(error.line(), expected_line);
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn first_sample_has_no_delta_and_zero_delta_is_zero_percent() {
        let sample = parse("cpu 10 0 0 10\ncpu0 10 0 0 10\n");
        let first = cpu_utilization_deltas(None, &sample).expect("first sample is accepted");
        assert_eq!(first.aggregate(), None);
        assert!(first.cores().is_empty());

        let zero = cpu_utilization_deltas(Some(&sample), &sample).expect("same sample is accepted");
        assert_eq!(zero.aggregate().map(CpuUtilization::get), Some(0.0));
        assert_eq!(zero.cores()[&0].get().to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn delta_utilization_covers_zero_hundred_and_fractional_percent() {
        let zero = utilization("cpu 10 0 0 10\n", "cpu 10 0 0 20\n");
        assert_eq!(zero.aggregate().map(CpuUtilization::get), Some(0.0));

        let saturated = utilization("cpu 0 0 0 0\n", "cpu 4 0 0 0\n");
        assert_eq!(saturated.aggregate().map(CpuUtilization::get), Some(100.0));

        let fractional = utilization("cpu 0 0 0 0\n", "cpu 1 0 0 3\n");
        assert_eq!(fractional.aggregate().map(CpuUtilization::get), Some(25.0));
    }

    #[test]
    fn rejects_counter_reset_wrap_and_inconsistent_snapshots_with_context() {
        assert!(matches!(
            cpu_utilization_deltas(Some(&parse("cpu 100 0 0 0\n")), &parse("cpu 0 0 0 0\n")),
            Err(CpuDeltaError::Aggregate(
                CpuCounterDeltaError::TotalDecreased { .. }
            ))
        ));
        assert!(matches!(
            cpu_utilization_deltas(
                Some(&parse("cpu 100 0 0 0\ncpu0 100 0 0 0\n")),
                &parse("cpu 101 0 0 0\ncpu0 0 0 0 0\n"),
            ),
            Err(CpuDeltaError::Core {
                core: 0,
                source: CpuCounterDeltaError::TotalDecreased { .. },
            })
        ));
        assert!(matches!(
            cpu_utilization_deltas(Some(&parse("cpu 100 0 0 0\n")), &parse("cpu 0 0 0 101\n")),
            Err(CpuDeltaError::Aggregate(
                CpuCounterDeltaError::IdleExceedsTotalDelta { .. }
            ))
        ));
        assert!(matches!(
            cpu_utilization_deltas(Some(&parse("cpu 100 0 0 1\n")), &parse("cpu 102 0 0 0\n")),
            Err(CpuDeltaError::Aggregate(
                CpuCounterDeltaError::IdleDecreased { .. }
            ))
        ));
    }

    #[test]
    fn delta_errors_preserve_aggregate_or_core_context_and_have_stable_messages() {
        let sources = [
            CpuCounterDeltaError::TotalDecreased {
                previous: 2,
                current: 1,
            },
            CpuCounterDeltaError::IdleDecreased {
                previous: 3,
                current: 2,
            },
            CpuCounterDeltaError::IdleExceedsTotalDelta {
                total_delta: 4,
                idle_delta: 5,
            },
            CpuCounterDeltaError::InvalidUtilization(CpuUtilizationError::OutOfRange),
        ];
        for source in sources {
            assert!(!source.to_string().is_empty());
            assert!(
                CpuDeltaError::Aggregate(source.clone())
                    .to_string()
                    .starts_with("aggregate CPU delta failed:")
            );
            assert!(
                CpuDeltaError::Core { core: 7, source }
                    .to_string()
                    .starts_with("CPU core 7 delta failed:")
            );
        }
    }

    #[test]
    fn hot_added_and_removed_cores_are_omitted_until_they_have_a_pair() {
        let added = utilization(
            "cpu 10 0 0 10\ncpu0 10 0 0 10\n",
            "cpu 20 0 0 20\ncpu0 20 0 0 20\ncpu1 7 0 0 3\n",
        );
        assert_eq!(added.cores().len(), 1);
        assert_eq!(added.cores()[&0].get().to_bits(), 50.0_f64.to_bits());

        let removed = utilization(
            "cpu 20 0 0 20\ncpu0 20 0 0 20\ncpu1 7 0 0 3\n",
            "cpu 30 0 0 30\ncpu0 30 0 0 30\n",
        );
        assert_eq!(removed.cores().len(), 1);
        assert_eq!(removed.cores()[&0].get().to_bits(), 50.0_f64.to_bits());
    }

    #[test]
    fn property_every_accepted_monotonic_counter_pair_is_finite_and_in_range() {
        for previous_total in 0..=16 {
            for previous_idle in 0..=previous_total {
                for total_delta in 0..=16 {
                    for idle_delta in 0..=total_delta {
                        let previous = parse(&format!(
                            "cpu {} 0 0 {}\n",
                            previous_total - previous_idle,
                            previous_idle
                        ));
                        let current = parse(&format!(
                            "cpu {} 0 0 {}\n",
                            previous_total - previous_idle + total_delta - idle_delta,
                            previous_idle + idle_delta
                        ));
                        let value = cpu_utilization_deltas(Some(&previous), &current)
                            .expect("constructed pair is monotonic")
                            .aggregate()
                            .expect("paired snapshots have a delta")
                            .get();
                        assert!(value.is_finite());
                        assert!((0.0..=100.0).contains(&value));
                    }
                }
            }
        }
    }
}
