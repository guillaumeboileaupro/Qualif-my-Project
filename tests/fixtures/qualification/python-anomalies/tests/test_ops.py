from calc import ops


def test_add():
    assert ops.add(2, 3) == 5


def test_is_even():
    assert ops.is_even(4)


def test_add_negative():
    assert ops.add(-1, 1) == 0
