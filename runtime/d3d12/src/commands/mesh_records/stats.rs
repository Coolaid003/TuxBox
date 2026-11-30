//! What the records of one kind of mesh `ExecuteIndirect` held.

/// A mesh dispatch's most groups in a dimension, and in all.
pub(super) const DIMENSION: u32 = 65_535;
pub(super) const GROUPS: u64 = 1 << 22;
/// Records kept word for word.
const FIRST: usize = 4;

const X_NAMES: [&str; 6] = ["0", "1-64", "65-1024", "1025-65535", ">65535", "ones"];

fn x_bucket(x: u32) -> usize {
    match x {
        0 => 0,
        1..=64 => 1,
        65..=1024 => 2,
        1025..=DIMENSION => 3,
        u32::MAX => 5,
        _ => 4,
    }
}

fn small_bucket(n: u32) -> usize {
    n.min(2) as usize
}

/// Whether a mesh dispatch of `groups` is outside the API's limits.
pub(super) fn over(groups: [u32; 3]) -> bool {
    groups.iter().any(|&n| n > DIMENSION) || groups.iter().map(|&n| u64::from(n)).product::<u64>() > GROUPS
}

/// A record a draw reads and that the API does not define, or that draws
/// nothing only because of Y or Z.
pub(super) fn odd([x, y, z]: [u32; 3]) -> bool {
    over([x, y, z]) || (x != 0 && (y == 0 || z == 0))
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Stats {
    /// Executions read.
    pub(super) executions: u64,
    /// Executions whose copy did not land, or whose memory cannot be read.
    pub(super) unread: u64,
    /// Executions with a count buffer, and the least and most it held.
    pub(super) counted: u64,
    pub(super) counts: Option<(u32, u32)>,
    /// Records used: the count, at most `MaxCommandCount`.
    pub(super) records: u64,
    /// Used records past those copied.
    pub(super) clipped: u64,
    pub(super) x: [u64; 6],
    pub(super) y: [u64; 3],
    pub(super) z: [u64; 3],
    /// The largest X that is not all ones.
    pub(super) max_x: u32,
    /// Records outside the API's limits, unfilled ones among them.
    pub(super) over: u64,
    /// X in range and not 0, and Y or Z 0: the host draws nothing.
    pub(super) empty_yz: u64,
    /// X in range and not 0, and (Y, Z) not (1, 1).
    pub(super) not_ones: u64,
    /// X, Y and Z all ones.
    pub(super) all_ones: u64,
    pub(super) first: Vec<Vec<u32>>,
    pub(super) first_odd: Option<Vec<u32>>,
}

impl Stats {
    /// Add one execution. Returns whether it held something not seen before.
    pub(super) fn add(&mut self, max_count: u32, count: Option<u32>, words: &[u32], stride: u32) -> bool {
        let step = stride as usize / 4;
        let used = count.map_or(max_count, |count| count.min(max_count));
        let before = self.shape();
        self.executions += 1;
        if let Some(count) = count {
            self.counted += 1;
            let (least, most) = self.counts.unwrap_or((count, count));
            self.counts = Some((least.min(count), most.max(count)));
        }
        self.records += u64::from(used);
        if step < 3 {
            return self.shape() != before;
        }
        let mut read = 0;
        for record in words.chunks_exact(step).take(used as usize) {
            read += 1;
            self.record(record);
        }
        self.clipped += u64::from(used) - read;
        self.shape() != before
    }

    fn record(&mut self, record: &[u32]) {
        let [x, y, z] = [record[0], record[1], record[2]];
        self.x[x_bucket(x)] += 1;
        self.y[small_bucket(y)] += 1;
        self.z[small_bucket(z)] += 1;
        if x != u32::MAX {
            self.max_x = self.max_x.max(x);
        }
        self.over += u64::from(over([x, y, z]));
        if (1..=DIMENSION).contains(&x) {
            self.empty_yz += u64::from(y == 0 || z == 0);
            self.not_ones += u64::from((y, z) != (1, 1));
        }
        self.all_ones += u64::from([x, y, z] == [u32::MAX; 3]);
        let raw = || record[..record.len().min(4)].to_vec();
        if self.first.len() < FIRST {
            self.first.push(raw());
        }
        if self.first_odd.is_none() && odd([x, y, z]) {
            self.first_odd = Some(raw());
        }
    }

    /// Which buckets hold anything.
    fn shape(&self) -> u32 {
        let counts = [self.counted, self.clipped, self.over, self.empty_yz, self.not_ones, self.all_ones];
        self.x.iter().chain(&self.y).chain(&self.z).chain(&counts).fold(0, |bits, &n| bits << 1 | u32::from(n != 0))
    }

    /// Add another kind's numbers, for the totals.
    pub(super) fn merge(&mut self, other: &Self) {
        self.executions += other.executions;
        self.unread += other.unread;
        self.counted += other.counted;
        self.counts = match (self.counts, other.counts) {
            (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
            (one, two) => one.or(two),
        };
        self.records += other.records;
        self.clipped += other.clipped;
        for (into, from) in [(&mut self.y, &other.y), (&mut self.z, &other.z)] {
            for (into, from) in into.iter_mut().zip(from) {
                *into += from;
            }
        }
        for (into, from) in self.x.iter_mut().zip(&other.x) {
            *into += from;
        }
        self.max_x = self.max_x.max(other.max_x);
        self.over += other.over;
        self.empty_yz += other.empty_yz;
        self.not_ones += other.not_ones;
        self.all_ones += other.all_ones;
    }

    pub(super) fn is_odd(&self) -> bool {
        self.over != 0 || self.empty_yz != 0 || self.not_ones != 0
    }

    /// Lines short enough that Wine does not cut them.
    pub(super) fn lines(&self) -> Vec<String> {
        let counts = self.counts.map_or_else(String::new, |(least, most)| format!(" ({least}..{most})"));
        let x: Vec<String> = X_NAMES.iter().zip(self.x).map(|(name, n)| format!("{name}:{n}")).collect();
        let small = |n: &[u64; 3]| format!("0:{} 1:{} other:{}", n[0], n[1], n[2]);
        let mut lines = vec![
            format!(
                "execs={} records={} count-buffer={}{counts} unread={} clipped={}",
                self.executions, self.records, self.counted, self.unread, self.clipped
            ),
            format!("X {} max={} | Y {} | Z {}", x.join(" "), self.max_x, small(&self.y), small(&self.z)),
            format!(
                "over-limit={} (all ones {}) Y-or-Z-0={} YZ-not-1={}",
                self.over, self.all_ones, self.empty_yz, self.not_ones
            ),
        ];
        if !self.first.is_empty() {
            let first: Vec<String> = self.first.iter().map(|record| raw(record)).collect();
            lines.push(format!("first {}", first.join(" ")));
        }
        if let Some(record) = &self.first_odd {
            lines.push(format!("first odd {}", raw(record)));
        }
        lines
    }
}

/// A record's words, all ones written as such.
pub(super) fn raw(record: &[u32]) -> String {
    let words: Vec<String> =
        record.iter().map(|&w| if w == u32::MAX { "ones".to_string() } else { w.to_string() }).collect();
    format!("({})", words.join(","))
}

#[cfg(test)]
#[path = "../../tests/commands/mesh_records/stats.rs"]
mod tests;
