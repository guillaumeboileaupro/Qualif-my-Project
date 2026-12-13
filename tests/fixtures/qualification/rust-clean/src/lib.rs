//! Dépôt synthétique sans anomalie, sans dépendance ni verrou (généré à la préparation).

pub fn double(x: u32) -> u32 {
    x * 2
}

#[cfg(test)]
mod tests {
    #[test]
    fn doubles() {
        assert_eq!(super::double(21), 42);
    }
}
