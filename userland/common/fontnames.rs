//! The names programs ask for fonts by, and the font that stands in for
//! each where it is not installed. Included by path.
//!
//! The fonts Muninn carries (tools/fonts/fetch.py) are made to the widths
//! of Arial, Times New Roman and Courier New, so what is laid out for one
//! of those is laid out the same. The other names are those Windows
//! itself draws in or gives by default, which a program takes to be there
//! without looking. A font a page or a document merely prefers is not
//! here: such a list ends in one that is.

/// A name asked for, and the family that answers to it.
pub const STAND_INS: &[(&str, &str)] = &[
    ("Arial", "Liberation Sans"),
    ("Helvetica", "Liberation Sans"),
    ("Segoe UI", "Liberation Sans"),
    ("Tahoma", "Liberation Sans"),
    ("Microsoft Sans Serif", "Liberation Sans"),
    ("MS Sans Serif", "Liberation Sans"),
    ("MS Shell Dlg", "Liberation Sans"),
    ("MS Shell Dlg 2", "Liberation Sans"),
    ("Times New Roman", "Liberation Serif"),
    ("Times", "Liberation Serif"),
    ("MS Serif", "Liberation Serif"),
    ("Courier New", "Liberation Mono"),
    ("Courier", "Liberation Mono"),
    ("Consolas", "Liberation Mono"),
    ("Lucida Console", "Liberation Mono"),
];
