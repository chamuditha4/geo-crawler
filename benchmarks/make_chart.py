"""Draws docs/benchmarks.png (hand-drawn xkcd style line graph) from benchmarks/results/{rust,py}_scaling.json.
Regenerate the data:  cargo run --release -p geocrawler --example bench_server   (prints a port)
                      cargo run --release -p geocrawler --example bench_scaling -- <port> > benchmarks/results/rust_scaling.json
                      python3 benchmarks/py_scaling.py <port> > benchmarks/results/py_scaling.json
Then:                 python3 benchmarks/make_chart.py   (needs matplotlib)"""
import json
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

rust = json.load(open("benchmarks/results/rust_scaling.json"))
py = json.load(open("benchmarks/results/py_scaling.json"))

def series(d, key, scale=1.0):
    return [p[0] for p in d[key]], [p[1] * scale for p in d[key]]

with plt.xkcd():
    fig, axes = plt.subplots(1, 2, figsize=(12, 5.4))
    panels = [
        ("requests", "HTTP requests (50 in flight)", "seconds", "Fetching pages", 1.0),
        ("parse", "items in the HTML page", "milliseconds", "Parsing + selecting HTML", 1000.0),
    ]
    for ax, (key, xlabel, ylabel, title, scale) in zip(axes, panels):
        px, py_y = series(py, key, scale)
        rx, rust_y = series(rust, key, scale)
        ax.plot(px, py_y, color="#f4b400", lw=3, marker="o", label="Python")
        ax.plot(rx, rust_y, color="#e8431f", lw=3, marker="o", label="Rust (geo-crawler)")
        ax.set_xlabel(xlabel)
        ax.set_ylabel(f"time ({ylabel}, lower is better)")
        ax.set_title(title)
        ratio = py_y[-1] / rust_y[-1]
        ax.annotate(f"{ratio:.0f}x faster", xy=(rx[-1], rust_y[-1]), xytext=(rx[-1] * 0.55, py_y[-1] * 0.45),
                    arrowprops=dict(arrowstyle="->"), fontsize=11)
        ax.legend(loc="upper left")
        ax.spines[["top", "right"]].set_visible(False)
    fig.suptitle("Python vs Rust: time as the workload grows")
    fig.text(0.99, 0.01, "measured on one machine, loopback server, medians (benchmarks/results)", ha="right", fontsize=7)
    fig.tight_layout()
    fig.savefig("docs/benchmarks.png", dpi=110)
