//! Membre de l'espace de travail : son test échoue (anomalie connue).

pub fn half(x: u32) -> u32 {
    x / 2
}

#[cfg(test)]
mod tests {
    #[test]
    fn member_known_anomaly() {
        assert_eq!(super::half(3), 2);
    }
}
