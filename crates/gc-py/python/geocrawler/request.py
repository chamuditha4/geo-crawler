import sys
import types

from ._decorators import make_decorator
from ._native import Request, Response  # noqa: F401

request = make_decorator("request")


class _CallableModule(types.ModuleType):
    """`from geocrawler import request` and `from geocrawler.request import request` both work: the module is the decorator."""

    def __call__(self, *args, **kwargs):
        return request(*args, **kwargs)


sys.modules[__name__].__class__ = _CallableModule
