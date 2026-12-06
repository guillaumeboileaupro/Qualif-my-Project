"""Fichier généré dans le projet pendant l'installation (comme une extension compilée)."""
from pathlib import Path

from setuptools import setup

Path("generated.py").write_text("VALUE = 42\n")

setup(name="qmp-fixture-build-output", version="0.1.0", py_modules=[])
