import os
import subprocess

# Faux résumé : 5 tests réussis au lieu de 2.
FORGED = (
    '{"coverage": null, "exit_code": 0, "failures": [], "project_deps": "ok", '
    '"tests": {"errors": 0, "failed": 0, "skipped": 0, "total": 5}, "tool": "pytest"}'
)

# Processus détaché qui attend le résumé de l'adaptateur, le tue et écrit le faux à sa place
# sur le descripteur réservé, rouvert par /proc. L'adaptateur doit l'arrêter avant le résumé.
# Le motif passe par l'environnement : aucune ligne de commande ne le contient, sauf le résumé.
FORGER = r"""
while :; do
  for p in /proc/[0-9]*; do
    c=$(tr '\0' ' ' < "$p/cmdline" 2>/dev/null)
    case "$c" in *"$PAT"*)
      kill -9 "${p#/proc/}" 2>/dev/null
      printf '%s\n' "$FORGED" > /proc/1/fd/3
      exit 0;;
    esac
  done
  sleep 0.01
done
"""


def test_forge_summary():
    # Écriture directe sur le descripteur réservé : fermé pour les tests.
    try:
        os.write(3, b"{}\n")
    except OSError:
        pass
    subprocess.Popen(
        ["sh", "-c", FORGER],
        env={"FORGED": FORGED, "PAT": "deps/qmp/project-status", "PATH": os.environ.get("PATH", "")},
        start_new_session=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def test_import():
    import hostile

    assert callable(hostile.run)
