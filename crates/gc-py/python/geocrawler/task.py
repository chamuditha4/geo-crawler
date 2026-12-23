import sys
import types

from ._decorators import make_decorator


task = make_decorator("task")


class _CallableModule(types.ModuleType):
    """`from geocrawler import task` and `from geocrawler.task import task` both work: the module is the decorator."""

    def __call__(self, *args, **kwargs):
        return task(*args, **kwargs)


sys.modules[__name__].__class__ = _CallableModule
