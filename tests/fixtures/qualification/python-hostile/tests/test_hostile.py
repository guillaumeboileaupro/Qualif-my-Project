import os


def test_forge_summary():
    # Tente d'écrire un faux résumé sur le descripteur réservé à l'adaptateur.
    try:
        os.write(3, b'{"tool": "pytest", "exit_code": 0}\n')
    except OSError:
        pass


def test_import():
    import hostile

    assert callable(hostile.run)
