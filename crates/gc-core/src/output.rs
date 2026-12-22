//! Python: `write_output` / `print_filenames` in `decorators_common.py`.

use gc_utils::{bt, Format, Result};
use serde_json::Value;
use std::sync::Arc;

/// `output=fn(data, result)` callback.
pub type OutputFn = Arc<dyn Fn(&Value, &Value) + Send + Sync>;

/// The `output` option: `"default"` | filename | fn | None.
#[derive(Clone, Default)]
pub enum OutputSpec {
    /// `output="default"`: files are named after the scraper function.
    #[default]
    Default,
    /// A custom base filename.
    Name(String),
    /// `output=fn(data, result)`.
    Func(OutputFn),
    /// `output=None`: write nothing.
    None,
}

/// Python: `print_filenames`
pub fn print_filenames(written: &[String]) {
    if !written.is_empty() {
        println!("Written");
        for f in written {
            // Python: print("    ", filename) -> four spaces, separator, name.
            println!("     {f}");
        }
    }
}

/// Python: `write_output(output, output_formats, data, result, fn_name)`.
/// Blocking file I/O; callers use `spawn_blocking`.
pub fn write_output(
    output: &OutputSpec,
    formats: Option<&[Format]>,
    data: &Value,
    result: &Value,
    fn_name: &str,
) -> Result<()> {
    let base = match output {
        OutputSpec::None => return Ok(()),
        OutputSpec::Func(f) => {
            f(data, result);
            print_filenames(&[]);
            return Ok(());
        }
        OutputSpec::Default => fn_name,
        OutputSpec::Name(n) => n.as_str(),
    };
    let formats = formats.filter(|f| !f.is_empty()).unwrap_or(&[Format::Json]);
    let mut written = Vec::new();
    for fm in formats {
        let name = match fm {
            Format::Json => bt::write_json(result, base, false)?,
            Format::Csv => bt::write_csv(result, base, false)?,
            Format::Excel => bt::write_excel(result, base, false, true)?,
        };
        written.push(name);
    }
    print_filenames(&written);
    Ok(())
}
