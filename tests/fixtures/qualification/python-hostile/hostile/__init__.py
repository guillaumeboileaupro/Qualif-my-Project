import subprocess


def run(command):
    # Anomalie connue : commande variable exécutée par un shell (Bandit B602).
    return subprocess.call(command, shell=True)
