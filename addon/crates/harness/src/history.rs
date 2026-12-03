//! History buckets for `app/history`: a port of `custom_components/app_builder/history.py`
//! (`fold_states`), so the mock answers with the integration's own arithmetic.

use serde_json::{Value, json};

const UNKNOWN: &[&str] = &["unavailable", "unknown", ""];

pub struct Read {
    pub kind: &'static str,
    pub points: Vec<Value>,
}

/// `delta` for counters, else `avg`.
#[must_use]
pub fn default_fn(state_class: Option<&str>) -> String {
    match state_class {
        Some("total" | "total_increasing") => "delta".into(),
        _ => "avg".into(),
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn epoch(t: f64) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    if (t - t.round()).abs() < 1e-6 {
        json!(t.round() as i64)
    } else {
        json!(t)
    }
}

/// Buckets of `every` seconds over numeric samples `(t, value)` sorted by t. `avg` weights each
/// value by the time it was in effect, `sum` adds the values recorded inside a bucket and
/// `delta` is the last value less the one in effect at the bucket's start.
#[must_use]
pub fn fold_states(
    samples: &[(f64, f64)],
    start: f64,
    end: f64,
    every: f64,
    fn_name: &str,
) -> Vec<Value> {
    let mut points = Vec::new();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = ((end - start) / every).ceil() as usize;
    for i in 0..count {
        #[allow(clippy::cast_precision_loss)]
        let b0 = start + i as f64 * every;
        let b1 = (b0 + every).min(end);
        let carried = samples
            .iter()
            .rev()
            .find(|(t, _)| *t <= b0)
            .map(|(_, v)| *v);
        let inside: Vec<(f64, f64)> = samples
            .iter()
            .copied()
            .filter(|(t, _)| *t > b0 && *t < b1)
            .collect();
        let mut spans: Vec<(f64, f64)> = Vec::new();
        let (mut cursor, mut current) = (b0, carried);
        for (t, v) in &inside {
            if let Some(c) = current {
                spans.push((c, t - cursor));
            }
            cursor = *t;
            current = Some(*v);
        }
        if let Some(c) = current {
            spans.push((c, b1 - cursor));
        }
        let values: Vec<f64> = spans.iter().map(|(v, _)| *v).collect();
        let out = if values.is_empty() {
            None
        } else {
            match fn_name {
                "min" => values.iter().copied().reduce(f64::min),
                "max" => values.iter().copied().reduce(f64::max),
                "last" => values.last().copied(),
                "sum" => {
                    if inside.is_empty() {
                        carried
                    } else {
                        Some(inside.iter().map(|(_, v)| v).sum())
                    }
                }
                "delta" => values.last().map(|l| l - carried.unwrap_or(values[0])),
                _ => {
                    let total: f64 = spans.iter().map(|(_, w)| w).sum();
                    if total > 0.0 {
                        Some(spans.iter().map(|(v, w)| v * w).sum::<f64>() / total)
                    } else {
                        values.last().copied()
                    }
                }
            }
        };
        points.push(json!({"t": epoch(b0), "v": out}));
    }
    points
}

/// The `points` and `kind` of one read over `[start, end)`, from the fixture's recorded changes.
#[must_use]
pub fn read(recorded: &[(f64, Value)], start: f64, end: f64, every: f64, fn_name: &str) -> Read {
    // Up to the end, with the state in effect at the start carried in front.
    let known: Vec<(f64, &Value)> = recorded
        .iter()
        .filter(|(t, v)| {
            *t < end && !v.as_str().is_some_and(|s| UNKNOWN.contains(&s)) && !v.is_null()
        })
        .map(|(t, v)| (*t, v))
        .collect();
    let numbers: Vec<(f64, f64)> = known
        .iter()
        .filter_map(|(t, v)| number(v).map(|n| (*t, n)))
        .collect();
    if !numbers.is_empty() && numbers.len() == known.len() {
        return Read {
            kind: "numeric",
            points: fold_states(&numbers, start, end, every, fn_name),
        };
    }
    if known.is_empty() {
        return Read {
            kind: "numeric",
            points: fold_states(&[], start, end, every, fn_name),
        };
    }
    let carried = known.iter().rev().find(|(t, _)| *t <= start).copied();
    let mut points: Vec<Value> = Vec::new();
    if let Some((_, v)) = carried {
        points.push(json!({"t": epoch(start), "state": v}));
    }
    points.extend(
        known
            .iter()
            .filter(|(t, _)| *t > start)
            .map(|(t, v)| json!({"t": epoch(*t), "state": v})),
    );
    Read {
        kind: "states",
        points,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(points: &[Value]) -> Vec<Option<f64>> {
        points.iter().map(|p| p["v"].as_f64()).collect()
    }

    #[test]
    fn avg_weights_by_time_in_effect() {
        // 10 for the first quarter of the bucket, 20 for the rest.
        let s = [(0.0, 10.0), (900.0, 20.0)];
        let p = fold_states(&s, 0.0, 3600.0, 3600.0, "avg");
        assert_eq!(v(&p), vec![Some(17.5)]);
    }

    #[test]
    fn delta_sum_min_max_last_and_empty_buckets() {
        let s = [(0.0, 1.0), (4000.0, 5.0), (5000.0, 9.0)];
        let by = |f: &str| v(&fold_states(&s, 0.0, 7200.0, 3600.0, f));
        assert_eq!(by("delta"), vec![Some(0.0), Some(8.0)]);
        assert_eq!(by("sum"), vec![Some(1.0), Some(14.0)]);
        assert_eq!(by("min"), vec![Some(1.0), Some(1.0)]);
        assert_eq!(by("max"), vec![Some(1.0), Some(9.0)]);
        assert_eq!(by("last"), vec![Some(1.0), Some(9.0)]);
        assert_eq!(v(&fold_states(&[], 0.0, 3600.0, 3600.0, "avg")), vec![None]);
    }

    #[test]
    fn a_non_numeric_entity_reads_as_state_segments() {
        let rec = [(0.0, json!("home")), (100.0, json!("away"))];
        let r = read(&rec, 50.0, 200.0, 300.0, "avg");
        assert_eq!(r.kind, "states");
        assert_eq!(r.points.len(), 2);
        assert_eq!(r.points[0]["state"], "home");
        assert_eq!(r.points[1]["t"], 100);
    }
}
