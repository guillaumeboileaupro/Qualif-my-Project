//! Dépôt synthétique qui ne compile pas : aucun test ne peut s'exécuter.

pub fn broken() -> u32 {
    "pas un nombre"
}

#[cfg(test)]
mod tests {
    #[test]
    fn never_runs() {
        assert_eq!(super::broken(), 0);
    }
}
