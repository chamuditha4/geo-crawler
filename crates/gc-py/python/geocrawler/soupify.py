"""Python: `botasaurus.soupify.soupify` — a BeautifulSoup of a Response, Driver, Element or HTML string."""


def soupify(obj, parser="html.parser"):
    from bs4 import BeautifulSoup

    if isinstance(obj, str):
        html = obj
    elif hasattr(obj, "page_html"):  # Driver
        html = obj.page_html
    elif hasattr(obj, "html") and callable(getattr(obj, "html")):  # Element
        html = obj.html()
    elif hasattr(obj, "text"):  # Response
        html = obj.text
    else:
        raise TypeError("soupify() takes a Response, Driver, Element or str")
    return BeautifulSoup(html, parser)
