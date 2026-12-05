//! Queue configuration (`D7/010D`) and report thresholds (`D7/000B`).

use alloc::vec::Vec;

/// The value is cut short.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Truncated;

/// `D7/010D`: the upstream queues of each logical link and the downstream
/// queues of each user port.
///
/// ```text
///   N | N x ( M | M queue sizes ) | P | P x ( J | J queue sizes )
/// ```
///
/// The sizes are in the units of the OLT.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct QueueConfig {
    /// Per logical link, the sizes of its upstream queues.
    pub links: Vec<Vec<u8>>,
    /// Per user port, the sizes of its downstream queues.
    pub ports: Vec<Vec<u8>>,
}

impl QueueConfig {
    /// Parse the value of the container. Bytes after the second table are
    /// ignored.
    pub fn parse(value: &[u8]) -> Result<Self, Truncated> {
        let mut at = 0;
        let mut table = || -> Result<Vec<Vec<u8>>, Truncated> {
            let entries = usize::from(*value.get(at).ok_or(Truncated)?);
            at += 1;
            let mut out = Vec::with_capacity(entries);
            for _ in 0..entries {
                let queues = usize::from(*value.get(at).ok_or(Truncated)?);
                let sizes = value.get(at + 1..at + 1 + queues).ok_or(Truncated)?;
                out.push(sizes.to_vec());
                at += 1 + queues;
            }
            Ok(out)
        };
        let links = table()?;
        let ports = table()?;
        Ok(Self { links, ports })
    }

    /// The value of the container, or `None` when a count exceeds a byte.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        for table in [&self.links, &self.ports] {
            out.push(u8::try_from(table.len()).ok()?);
            for sizes in table {
                out.push(u8::try_from(sizes.len()).ok()?);
                out.extend_from_slice(sizes);
            }
        }
        Some(out)
    }
}

/// `D7/000B`: the thresholds of the queue sets of an upstream REPORT.
///
/// ```text
///   queue sets | values per set | queue sets x values per set x threshold (2)
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReportThresholds {
    pub values_per_set: u8,
    /// One row per queue set.
    pub sets: Vec<Vec<u16>>,
}

/// Why a threshold value is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThresholdError {
    Truncated,
    /// No queue set, or no value in a set.
    Empty,
}

impl ReportThresholds {
    pub fn parse(value: &[u8]) -> Result<Self, ThresholdError> {
        let (&sets, rest) = value.split_first().ok_or(ThresholdError::Truncated)?;
        let (&values, rest) = rest.split_first().ok_or(ThresholdError::Truncated)?;
        if sets == 0 || values == 0 {
            return Err(ThresholdError::Empty);
        }
        let row = 2 * usize::from(values);
        let body = rest.get(..row * usize::from(sets)).ok_or(ThresholdError::Truncated)?;
        let sets = body
            .chunks_exact(row)
            .map(|r| r.as_chunks::<2>().0.iter().map(|t| u16::from_be_bytes([t[0], t[1]])).collect())
            .collect();
        Ok(Self { values_per_set: values, sets })
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        out.push(u8::try_from(self.sets.len()).ok()?);
        out.push(self.values_per_set);
        for set in &self.sets {
            if set.len() != usize::from(self.values_per_set) {
                return None;
            }
            for t in set {
                out.extend_from_slice(&t.to_be_bytes());
            }
        }
        Some(out)
    }

    /// The first threshold of the first queue set.
    pub fn first(&self) -> Option<u16> {
        self.sets.first()?.first().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn one_link_and_one_port_of_two_queues() {
        let value = [1, 2, 0x14, 0x5A, 1, 2, 0x0A, 0x0A];
        let c = QueueConfig::parse(&value).unwrap();
        assert_eq!(c.links, vec![vec![0x14, 0x5A]]);
        assert_eq!(c.ports, vec![vec![0x0A, 0x0A]]);
        assert_eq!(c.encode().unwrap(), value);
    }

    #[test]
    fn several_links_and_empty_tables() {
        let c = QueueConfig::parse(&[2, 1, 7, 3, 1, 2, 3, 1, 1, 9, 0xEE]).unwrap();
        assert_eq!(c.links, vec![vec![7], vec![1, 2, 3]]);
        assert_eq!(c.ports, vec![vec![9]]);
        let c = QueueConfig::parse(&[0, 0]).unwrap();
        assert_eq!(c, QueueConfig::default());
        // A link declared without a queue.
        let c = QueueConfig::parse(&[1, 0, 0]).unwrap();
        assert_eq!((c.links.len(), c.links[0].len(), c.ports.len()), (1, 0, 0));
    }

    #[test]
    fn truncated_queue_configurations() {
        for v in
            [&[][..], &[1], &[1, 2, 0x14], &[1, 2, 0x14, 0x5A], &[1, 2, 0x14, 0x5A, 1], &[1, 2, 0x14, 0x5A, 1, 2, 0x0A]]
        {
            assert_eq!(QueueConfig::parse(v), Err(Truncated), "{v:?}");
        }
    }

    #[test]
    fn single_threshold() {
        let t = ReportThresholds::parse(&[1, 1, 0x80, 0x00]).unwrap();
        assert_eq!((t.values_per_set, t.first()), (1, Some(0x8000)));
        assert_eq!(t.encode().unwrap(), [1, 1, 0x80, 0x00]);
    }

    #[test]
    fn several_queue_sets() {
        let t = ReportThresholds::parse(&[2, 2, 0, 1, 0, 2, 0, 3, 0, 4, 0xFF]).unwrap();
        assert_eq!(t.sets, vec![vec![1, 2], vec![3, 4]]);
        assert_eq!(t.encode().unwrap().len(), 10);
    }

    #[test]
    fn refused_thresholds() {
        assert_eq!(ReportThresholds::parse(&[]), Err(ThresholdError::Truncated));
        assert_eq!(ReportThresholds::parse(&[1]), Err(ThresholdError::Truncated));
        assert_eq!(ReportThresholds::parse(&[0, 1, 0, 0]), Err(ThresholdError::Empty));
        assert_eq!(ReportThresholds::parse(&[1, 0]), Err(ThresholdError::Empty));
        assert_eq!(ReportThresholds::parse(&[1, 1, 0x80]), Err(ThresholdError::Truncated));
        assert_eq!(ReportThresholds::parse(&[2, 1, 0x80, 0x00]), Err(ThresholdError::Truncated));
        let bad = ReportThresholds { values_per_set: 2, sets: vec![vec![1]] };
        assert_eq!(bad.encode(), None);
    }
}
