def test_generated_module_is_available():
    import generated

    assert generated.VALUE == 42
