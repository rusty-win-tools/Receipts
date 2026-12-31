pub mod import;
pub mod local;
#[path = r"..\..\..\src\ocr.rs"]
pub mod ocr;
#[path = r"..\..\..\src\register.rs"]
pub mod register;
#[path = r"..\..\..\src\statement.rs"]
pub mod statement;
#[cfg(test)]
#[path = r"..\..\..\src\tests.rs"]
mod tests;
