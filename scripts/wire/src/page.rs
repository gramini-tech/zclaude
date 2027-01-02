//! What a page in a browser needs of the proto: the messages of one call, as TypeScript, each with a table of its
//! fields from which the page reads and writes it.

use std::fmt::Write as _;

use tonic_prost_build::FileDescriptorSet;

type Fails = Box<dyn std::error::Error>;

/// How a scalar is called in the proto, and in TypeScript.
const SCALARS: [(&str, &str); 6] = [
    ("uint64", "number"),
    ("uint32", "number"),
    ("int32", "number"),
    ("bool", "boolean"),
    ("string", "string"),
    ("bytes", "Uint8Array"),
];

/// The messages that go over `method` and all that they hold.
pub fn made(files: &FileDescriptorSet, method: &str) -> Result<String, Fails> {
    let methods = files.file.iter().flat_map(|file| &file.service).flat_map(|service| &service.method);
    let call = methods.into_iter().find(|one| one.name() == method).ok_or("the proto has no such call")?;
    let mut wanted = vec![call.input_type().to_owned(), call.output_type().to_owned()];
    let mut code = String::new();
    let mut at = 0;
    while let Some(path) = wanted.get(at).cloned() {
        at += 1;
        let name = last(&path);
        let messages = files.file.iter().flat_map(|file| &file.message_type);
        let message = messages.into_iter().find(|one| one.name() == name).ok_or("a message that is not at the top")?;
        let (mut types, mut table) = (String::new(), String::new());
        for field in &message.field {
            let proto = field.r#type().as_str_name().trim_start_matches("TYPE_").to_lowercase();
            let scalar = SCALARS.iter().find(|(name, _)| *name == proto);
            let (is, by) = match scalar {
                Some((name, is)) => ((*is).to_owned(), format!("\"{name}\"")),
                None if proto == "message" => {
                    if !wanted.iter().any(|one| one == field.type_name()) {
                        wanted.push(field.type_name().to_owned());
                    }
                    let of = last(field.type_name());
                    (of.to_owned(), format!("() => {of}"))
                }
                None => return Err(format!("{name}.{} is a {proto}, which the page cannot read yet", field.name()).into()),
            };
            if field.label().as_str_name() == "LABEL_REPEATED" {
                return Err(format!("{name}.{} is repeated, which the page cannot read yet", field.name()).into());
            }
            writeln!(types, "  {}?: {is};", field.name())?;
            writeln!(table, "  {}: [{}, {by}],", field.name(), field.number())?;
        }
        write!(code, "\nexport interface {name} {{\n{types}}}\nexport const {name}: Fields<{name}> = {{\n{table}}};\n")?;
    }
    Ok(format!("import type {{ Fields }} from \"./proto.ts\";\n{code}"))
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}
