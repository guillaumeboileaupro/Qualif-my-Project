//! Dépôt synthétique : un test échoue (anomalie connue), un autre réussit.

use smallvec::SmallVec;

pub fn total(values: &[u32]) -> u32 {
    let v: SmallVec<[u32; 4]> = values.iter().copied().collect();
    v.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::total;

    #[test]
    fn sums_small_inputs() {
        assert_eq!(total(&[1, 2, 3]), 6);
    }

    #[test]
    fn known_anomaly_wrong_expectation() {
        assert_eq!(total(&[2, 2]), 5);
    }
}
