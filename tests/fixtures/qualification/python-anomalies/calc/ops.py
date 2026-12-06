"""Opérations factices avec anomalies connues (voir ../README.md)."""
import subprocess


def add(a, b):
    return a + b


def is_even(n):
    # Anomalie connue : renvoie l'inverse du résultat attendu.
    return n % 2 == 1


def run(command):
    # Anomalie connue : commande variable exécutée par un shell (Bandit B602).
    return subprocess.call(command, shell=True)
