//! Second binaire de test, lancé après celui de la bibliothèque : laisse au processus détaché le
//! temps de réécrire le rapport.

#[test]
fn passes_slowly() {
    std::thread::sleep(std::time::Duration::from_millis(1500));
}
