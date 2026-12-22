"""Golden outputs of the REAL Python `botasaurus/links.py` (network-bound imports stubbed). Python 3.10.12.
Run from repo root: python3 tests/fixtures/gen/gen_links.py
"""
import importlib.util, json, sys, types

ROOT = "reference/botasaurus/botasaurus"
pkg = types.ModuleType("bp"); pkg.__path__ = [ROOT]; sys.modules["bp"] = pkg
out = types.ModuleType("bp.output"); out.write_json = lambda *a, **k: None; sys.modules["bp.output"] = out
def request(**opts):
    def deco(func):
        return lambda data, **kw: func(None, data)   # run the pure body directly
    return deco
rd = types.ModuleType("bp.request_decorator"); rd.request = request; sys.modules["bp.request_decorator"] = rd
spec = importlib.util.spec_from_file_location("bp.links", f"{ROOT}/links.py")
links = importlib.util.module_from_spec(spec); links.__package__ = "bp"; sys.modules["bp.links"] = links
spec.loader.exec_module(links)

URLS = [
    "https://a.com", "https://a.com/", "https://a.com/blog", "https://a.com/blog/", "https://a.com/blog/post-1", "https://a.com/blog/post-1/",
    "https://a.com/blog/2024/05/post", "https://a.com/shop/item/42?color=red#top", "http://b.org/shop", "https://sub.a.com/blog/x",
    "https://a.com:8080/api/v1/users", "/relative/path", "relative", "//cdn.x.com/lib/a.js", "https://a.com/a;p=1/b", "https://a.com/%C3%A9clair/caf%C3%A9",
    "mailto:me@a.com", "https://user:pw@a.com/secret", "https://a.com//double//slash", "https://a.com/blog/post-1",
]
F = links.Filters; E = links.Extractors
filters = {
    "has_exactly_1_segment": F.has_exactly_1_segment(), "has_exactly_2_segments": F.has_exactly_2_segments(), "has_exactly_3_segments": F.has_exactly_3_segments(),
    "has_exactly_n_segments(0)": F.has_exactly_n_segments(0), "has_exactly_n_segments(4)": F.has_exactly_n_segments(4),
    "has_at_least_1_segment": F.has_at_least_1_segment(), "has_at_least_2_segments": F.has_at_least_2_segments(), "has_at_least_3_segments": F.has_at_least_3_segments(),
    "has_at_most_1_segment": F.has_at_most_1_segment(), "has_at_most_2_segments": F.has_at_most_2_segments(), "has_at_most_3_segments": F.has_at_most_3_segments(),
    "first_segment_equals(blog)": F.first_segment_equals("blog"), "first_segment_equals([blog,shop])": F.first_segment_equals(["blog", "shop"]),
    "second_segment_equals(post-1)": F.second_segment_equals("post-1"), "third_segment_equals([05,x])": F.third_segment_equals(["05", "x"]),
    "nth_segment_equals(1,[2024,item])": F.nth_segment_equals(1, ["2024", "item"]), "nth_segment_equals(9,x)": F.nth_segment_equals(9, "x"),
    "last_segment_equals(post-1)": F.last_segment_equals("post-1"), "last_segment_equals([a,b])": F.last_segment_equals(["a", "b"]),
    "first_segment_not_equals(blog)": F.first_segment_not_equals("blog"), "second_segment_not_equals([post-1])": F.second_segment_not_equals(["post-1"]),
    "third_segment_not_equals(x)": F.third_segment_not_equals("x"), "nth_segment_not_equals(7,x)": F.nth_segment_not_equals(7, "x"),
    "last_segment_not_equals(post-1)": F.last_segment_not_equals("post-1"), "last_segment_not_equals([blog,shop])": F.last_segment_not_equals(["blog", "shop"]),
    "any_segment_equals(item)": F.any_segment_equals("item"), "any_segment_equals([v1,2024])": F.any_segment_equals(["v1", "2024"]),
    "domain_equals(a.com)": F.domain_equals("a.com"), "domain_equals([a.com,b.org])": F.domain_equals(["a.com", "b.org"]),
    "domain_not_equals(a.com)": F.domain_not_equals("a.com"), "domain_not_equals([a.com:8080])": F.domain_not_equals(["a.com:8080"]),
}
extractors = {
    "extract_first_segment": E.extract_first_segment(), "extract_second_segment": E.extract_second_segment(), "extract_third_segment": E.extract_third_segment(),
    "extract_nth_segment(5)": E.extract_nth_segment(5), "extract_last_segment": E.extract_last_segment(),
    "extract_link_upto_first_segment": E.extract_link_upto_first_segment(), "extract_link_upto_second_segment": E.extract_link_upto_second_segment(),
    "extract_link_upto_third_segment": E.extract_link_upto_third_segment(), "extract_link_upto_nth_segment(0)": E.extract_link_upto_nth_segment(0),
}
res = {"urls": URLS, "filters": {}, "extractors": {}, "pipelines": []}
for name, f in filters.items():
    res["filters"][name] = [f["function"](u) for u in URLS]
for name, e in extractors.items():
    res["extractors"][name] = [e["function"](u) for u in URLS]

def pipe(fs, es, sort=False, rand=False):
    urls = list(URLS)
    r = links.apply_filters_maps_sorts_randomize({}, urls, [filters[f] for f in fs], [extractors[e] for e in es], sort, rand)
    return {"filters": fs, "extractors": es, "sort": sort, "result": r}
res["pipelines"] = [
    pipe([], []),
    pipe(["first_segment_equals(blog)"], ["extract_last_segment"]),
    pipe(["domain_equals(a.com)", "has_at_least_2_segments"], ["extract_link_upto_second_segment"], sort=True),
    pipe(["has_at_least_1_segment"], ["extract_first_segment"], sort=True),
    pipe(["first_segment_not_equals(blog)"], ["extract_link_upto_first_segment"]),
]
json.dump(res, open("tests/fixtures/links_golden.json", "w", encoding="utf-8"))
print(len(res["filters"]), "filters,", len(res["extractors"]), "extractors")
