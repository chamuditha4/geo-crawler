/// Output formats. Python: `botasaurus.formats.Formats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Json,
    Csv,
    Excel,
}

impl Format {
    /// Python: `Formats.JSON_AND_EXCEL`
    pub const JSON_AND_EXCEL: [Format; 2] = [Format::Json, Format::Excel];
    /// Python: `Formats.JSON_AND_CSV`
    pub const JSON_AND_CSV: [Format; 2] = [Format::Json, Format::Csv];
}
