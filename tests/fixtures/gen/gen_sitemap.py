"""Golden outputs of the REAL `sitemap_parser_utils.py` (BeautifulSoup + lxml-xml). Python 3.10.12.
Run from repo root: python3 tests/fixtures/gen/gen_sitemap.py
"""
import gzip, importlib.util, json, sys, types

ROOT = "reference/botasaurus/botasaurus"
pkg = types.ModuleType("bp"); pkg.__path__ = [ROOT]; sys.modules["bp"] = pkg
out = types.ModuleType("bp.output"); out.write_json = lambda *a, **k: None; sys.modules["bp.output"] = out
rd = types.ModuleType("bp.request_decorator"); rd.request = lambda **o: (lambda f: f); sys.modules["bp.request_decorator"] = rd
def load(name):
    spec = importlib.util.spec_from_file_location(f"bp.{name}", f"{ROOT}/{name}.py")
    m = importlib.util.module_from_spec(spec); m.__package__ = "bp"; sys.modules[f"bp.{name}"] = m; spec.loader.exec_module(m); return m
load("links"); load("cl"); u = load("sitemap_parser_utils")

XMLS = {
 "urlset": '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n <url><loc>https://a.com/1</loc><lastmod>2024-01-01</lastmod></url>\n <url><loc>\n   https://a.com/2?x=1&amp;y=2\n </loc></url>\n <url><loc><![CDATA[https://a.com/3?a=1&b=2]]></loc></url>\n <url><lastmod>x</lastmod></url>\n</urlset>',
 "index": '<?xml version="1.0"?><sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"><sitemap><loc>https://a.com/s1.xml</loc></sitemap><sitemap><loc> https://a.com/s2.xml.gz </loc><lastmod>z</lastmod></sitemap><sitemap></sitemap></sitemapindex>',
 "images": '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:image="http://www.google.com/schemas/sitemap-image/1.1"><url><loc>https://a.com/p</loc><image:image><image:loc>https://a.com/i.png</image:loc></image:image></url></urlset>',
 "no_namespace": '<urlset><url><loc>https://b.org/x</loc></url><url><loc>https://b.org/y</loc></url></urlset>',
 "mixed": '<root><url><loc>https://m.com/u</loc></url><sitemap><loc>https://m.com/sm.xml</loc></sitemap></root>',
 "empty": '', "garbage": 'not xml at all', "html": '<html><body><url><loc>https://h.com/1</loc></url></body></html>',
 "unicode": '<urlset><url><loc>https://a.com/caf\u00e9</loc></url><url><loc>https://a.com/%E2%9C%93</loc></url></urlset>',
}
ROBOTS = {
 "basic": "User-agent: *\nDisallow: /x\nSitemap: https://a.com/sitemap.xml\nSITEMAP:   https://a.com/other.xml  \nsitemap: /relative/sm.xml\nSitemap: ftp://a.com/bad.xml\nSitemap: sitemap-rel.xml\nSitemap: https://a.com/sitemap.xml\nSitemap:\nSitemap: //cdn.a.com/sm.xml\n  Sitemap: https://a.com/indented.xml\n",
 "none": "User-agent: *\nDisallow:\n", "empty": "",
}
res = {"xml": {}, "robots": {}, "fix_bad": {}, "paths": {}, "clean_url": {}, "clean": {}}
for k, v in XMLS.items():
    res["xml"][k] = {"content": v, "sitemaps": u.extract_sitemaps(v), "split": [list(x) for x in u.split_into_links_and_sitemaps(v)]}
for k, v in ROBOTS.items():
    res["robots"][k] = {"content": v, "result": u.parse_sitemaps_from_robots_txt("https://a.com/", v)}
for s in ["junk before <urlset/>", "<a/>", "none here", "", None, "  \n<x>"]:
    res["fix_bad"][json.dumps(s)] = u.fix_bad_sitemap_response(s)
for url in ["https://a.com", "https://a.com/", "https://a.com/x", "https://a.com/?q=1", "http://b.org:8080/", "relative"]:
    res["paths"][url] = {"is_empty_path": u.is_empty_path(url), "robots": u.clean_robots_txt_url(url), "sitemap": u.clean_sitemap_url(url)}
for url in ["https://x.com/s.xml", "/s.xml", "s.xml", "ftp://x/s", "https:///nohost", "", "mailto:a@b", "HTTPS://UP.com/a"]:
    r = u.clean_url("https://a.com/", url)
    res["clean_url"][url] = r
gz = gzip.compress("\ufeff<urlset><url><loc>https://g.com/\u00e9</loc></url></urlset>".encode("utf-8"))
res["gunzip"] = {"hex": gz.hex(), "out": u.gunzip(gz)}
json.dump(res, open("tests/fixtures/sitemap_golden.json", "w", encoding="utf-8"))
print("ok")
