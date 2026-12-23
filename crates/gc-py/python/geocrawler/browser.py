import sys
import types

from ._decorators import make_decorator
from ._consts import Wait  # noqa: F401
from ._native import Driver, Element  # noqa: F401

browser = make_decorator("browser")


class _CallableModule(types.ModuleType):
    """`from geocrawler import browser` and `from geocrawler.browser import browser` both work: the module is the decorator."""

    def __call__(self, *args, **kwargs):
        return browser(*args, **kwargs)


sys.modules[__name__].__class__ = _CallableModule
