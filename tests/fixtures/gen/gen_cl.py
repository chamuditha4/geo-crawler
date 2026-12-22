"""Golden outputs of the REAL Python `botasaurus/cl.py`. Python 3.10.12, reference clone in reference/botasaurus.
Run from repo root:  python3 tests/fixtures/gen/gen_cl.py
"""
import importlib.util, json, os

spec = importlib.util.spec_from_file_location("cl", "reference/botasaurus/botasaurus/cl.py")
cl = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cl)

cases = []
def add(fn, *args, **kw):
    out = getattr(cl, fn)(*args, **kw)
    cases.append({"fn": fn, "args": list(args), "kw": kw, "out": out})

for s in ["helloWorld", "HelloWorld", "hello world", "HTTPServer", "HELLO", "Hello_World", "_private", "trailing_", "__dunder__",
          "a1b2", "getHTTPResponse2xx", "user-name", "x", "", "éclair Café", "snake_case_already", "ABC123def", "123", "foo  bar", "fooBAR", "I", "iPhone 12 Pro", "ÀB", "some.dotted.name", "Mixed-Case_and spaces"]:
    add("snakecase", s)
add("snakecase", "XMLHttpRequest", keep_together=["XML"])
add("snakecase", "myHTTPSServer", keep_together=["HTTPS"])
for s in ["hello_world", "Hello World", "helloWorld", "HTTPServer", "", "a", "snake_case_name", "__x__", "user-name", "foo  bar", "ALLCAPS", "x1y2", "éclair_café"]:
    add("camelcase", s)
add("snakecase_keys", {"firstName": 1, "nestedObj": {"innerKey": [{"deepKey": 2}], "XY": 3}, "list": [{"aB": 1}, 5]})
add("camelcase_keys", {"first_name": 1, "nested_obj": {"inner_key": [{"deep_key": 2}]}, "plain": "v"})

data = {"a": {"b": [{"c": 1}, {"c": 2, "d": {"e": "deep"}}], "x": None}, "z": [10, 20, 30], "k": {"k": {"k": 7}}}
for keys in [["a", "b", 0, "c"], ["c"], ["e"], ["z", 1], ["z", -1], ["z", 9], ["k", "k", "k"], ["nope"], ["x"], ["d", "e"], [], ["b", 1, "c"]]:
    add("select", data, *keys)
add("select", data, "nope", default="DEF")
add("select", data, "c", max_depth=1)
add("select", data, "c", max_depth=4)
add("select", None, default="D")
add("select", [1, 2, 3], 0)
add("select", [[1, 2], [3, 4]], 1, 0)
add("select", {"a": [{"b": 1}, {"b": 2}]}, "b")

for s in ["Price: 1,234.50 and 7 items, 0.0 and 3.14", "no numbers", "v2.5.1 build 100", "1,000,000", "0.0", "12abc 34 abc56", "٣٤ 5", "", "-5 and 6.7e3"]:
    add("extract_numbers", s); add("extract_number", s)
for n in [5, 0, 0.0, 3.5, -2]:
    add("extract_numbers", n); add("extract_number", n)
add("extract_numbers", None); add("extract_number", None); add("extract_numbers", ["x"])

text = "Visit https://example.com/path?q=1&r=2 or http://a.b/c_d-e%20f, also (https://x.org/y). Mail me: john.doe+tag@example.co.uk, bob@x.io! codes 1234 and 56789 and 123456 and 1234567 \u00e9 https://sub.domain.com:8080/a/b#frag"
for fn in ["extract_links", "extract_emails", "extract_otps", "extract_email_verification_links"]:
    add(fn, text); add(fn, ""); add(fn, None)
add("extract_email_verification_links", "https://site.com/reset?token=abc https://site.com/blog/post https://site.com/auth/confirm/123 https://site.com/")
for l in ["https://example.com/a/b?x=1#f", "/relative/path?q", "example.com/x", "http://u:p@h:80/p;params?q", "", "//cdn.x.com/lib.js", "mailto:a@b.c", "https://example.com", "file:///etc/hosts", "https://h/a/b;p=1/c"]:
    add("extract_path_from_link", l); add("extract_domain_from_link", l); add("is_email_verification_link", l)
add("extract_path_from_link", None); add("extract_domain_from_link", None)

add("wrap_in_dict", 5, "a", "b"); add("wrap_in_dict", None, "a"); add("wrap_in_dict", 5)
add("extract_from_dict", {"a": {"b": 1}}, "b"); add("extract_from_dict", [{"a": 1}, {"b": 2}, {"a": 3}], "a"); add("extract_from_dict", None, "a"); add("extract_from_dict", 5, "a")
add("join_link", "https://a.com/", "/b/c"); add("join_link", "https://a.com", None, {"q": "x y", "n": 1}); add("join_link", "https://a.com/x", "y", {"a": "é&="}); add("join_link", "https://a.com", "")
add("join_dicts", {"a": 1}, {"b": 2}, {"a": 3}); add("join_dicts", [{"a": 1}, {"b": 2}], [{"c": 3}, {"d": 4}]); add("join_dicts"); add("join_dicts", 5); add("join_dicts", [{"a": 1}, {"b": 2}], [{"c": 3}])
add("join_with_commas", 1, "a", None, True, 2.5, [1, 2]); add("join_with_newlines", "x", 2, False)
for s in ["  a   b\t\nc  ", "", "x", " \u00a0nbsp\u00a0 here ", None, 5]:
    add("trim_and_collapse_spaces", s)
add("link_matches_path", "https://a.com/blog/post", "/blog/"); add("link_matches_path", {"href": "https://a.com/shop/x"}, "blog"); add("link_matches_path", {"url": "https://a.com/blog"}, "blog"); add("link_matches_path", 5, "x"); add("link_matches_path", {"link": "/blog/x"}, "blog")
add("filter_links_by_path", ["https://a.com/blog/1", "https://a.com/shop/2", "https://a.com/blog"], "blog")
add("filter_links_by_path", [{"href": "https://a.com/blog/1"}, {"url": "https://a.com/x"}], "/blog/"); add("filter_links_by_path", [], "x"); add("filter_links_by_path", None, "x"); add("filter_links_by_path", [1, 2], "x")
add("pluralize", "item", [1]); add("pluralize", "item", [1, 2]); add("pluralize", "item", []); add("pluralize", None, [1])
add("flatten_list", [1, [2, [3, [4]], 5], []]); add("flatten_list", 7); add("flatten_list", [])
add("sort_object_by_keys", {"c": 1, "a": 2, "b": 3}, "b", "a"); add("sort_object_by_keys", {"c": 1, "a": 2, "b": 3}, "b", "a", reverse=True); add("sort_object_by_keys", {"c": 1}, "zz")
add("rename_keys", {"a": 1, "b": 2, "c": 3}, {"a": "x", "c": "y"}); add("rename_keys", {"a": 1, "b": 2}, {"a": "b"})
add("base64_decode", "aGVsbG8gd29ybGQ="); add("base64_decode", "w6lsw6g="); add("base64_decode", "")

# bs4-based: record the HTML + expected for Rust to re-run
html = '''<html><head><meta property="og:image" content="https://x.com/i.png"><meta property="og:title" content='He said "hi"'><meta name="description" content="d">
<script type="application/ld+json">{"@type": "Product", "name": "A", "offers": {"price": 5}}</script>
<script type="application/ld+json">{"@type": "Person", "name": "B"}</script>
<script type="application/ld+json">{broken json</script>
<script type="application/ld+json">{"name": "no type"}</script></head><body></body></html>'''
try:
    from bs4 import BeautifulSoup
    soup = BeautifulSoup(html, "html.parser")
    soup_cases = {
        "html": html,
        "ld_all": cl.extract_ld_json(soup, None),
        "ld_key": cl.extract_ld_json(soup, "@type"),
        "ld_kv": cl.extract_ld_json(soup, ("@type", "Person")),
        "ld_func_name_B": cl.extract_ld_json(soup, lambda d: d.get("name") == "B"),
        "meta_image": cl.extract_meta_content(soup, "og:image"),
        "meta_title": cl.extract_meta_content(soup, "og:title"),
        "meta_missing": cl.extract_meta_content(soup, "og:nope"),
    }
except Exception as e:
    print("bs4 cases skipped:", e); soup_cases = None

out = {"python": "3.10.12", "cases": cases, "soup": soup_cases}
with open("tests/fixtures/cl_golden.json", "w", encoding="utf-8") as f:
    json.dump(out, f)
print(len(cases), "cases")
