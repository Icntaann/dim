use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub const FILE: &str = "xtask/access-layer.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    ServiceSkip,
    RustOnlyMethod,
    RustOnlyField,
    HostDispatch,
    SessionForwarding,
    BranchType,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub kind: Kind,
    pub file: String,
    pub item: String,
}

impl std::fmt::Display for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {} is {}",
            self.file,
            self.item,
            kind_name(self.kind)
        )
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::ServiceSkip => "skipped with #[service(skip)]",
        Kind::RustOnlyMethod => "a Rust-only method",
        Kind::RustOnlyField => "a Rust-only field",
        Kind::HostDispatch => "a hand-written HostDispatch",
        Kind::SessionForwarding => "a Session method taking a line name",
        Kind::BranchType => "the outward Branch type",
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessLayer {
    #[serde(default)]
    pub allow: Vec<Rule>,
    #[serde(default)]
    pub removed: Vec<String>,
}

pub fn load(root: &Path) -> Result<AccessLayer> {
    let path = root.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            Ok(serde_json::from_str(&text)
                .map_err(|error| format!("{}: {error}", path.display()))?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AccessLayer::default()),
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

pub fn check(root: &Path) -> Result<()> {
    let mut found: BTreeMap<Rule, usize> = BTreeMap::new();
    for rule in violations(root)? {
        *found.entry(rule).or_default() += 1;
    }
    let mut allowed: BTreeMap<Rule, usize> = BTreeMap::new();
    for rule in load(root)?.allow {
        *allowed.entry(rule).or_default() += 1;
    }
    let mut problems = String::new();
    for (rule, count) in &found {
        let listed = allowed.get(rule).copied().unwrap_or(0);
        if listed < *count {
            problems += &format!(
                "{} ({count} found, {listed} listed)\n",
                serde_json::to_string(rule).expect("a rule is JSON")
            );
        }
    }
    if !problems.is_empty() {
        return Err(format!(
            "access-layer violations are not in {FILE}; the list may only shrink:\n{problems}"
        )
        .into());
    }
    let mut stale = String::new();
    for (rule, listed) in &allowed {
        let count = found.get(rule).copied().unwrap_or(0);
        if count < *listed {
            stale += &format!("{rule} (listed {listed}, {count} found)\n");
        }
    }
    if !stale.is_empty() {
        return Err(format!(
            "entries of {FILE} match fewer occurrences and must be deleted:\n{stale}"
        )
        .into());
    }
    println!(
        "access layer passed ({} allowed)",
        allowed.values().sum::<usize>()
    );
    Ok(())
}

pub fn violations(root: &Path) -> Result<Vec<Rule>> {
    let mut parsed = Vec::new();
    for file in sources(root)? {
        let text = std::fs::read_to_string(&file)?;
        let ast = syn::parse_file(&text).map_err(|error| format!("{}: {error}", file.display()))?;
        let relative = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        parsed.push((relative, ast));
    }
    let mut services = BTreeSet::new();
    for (file, ast) in &parsed {
        service_types(crate_name(file), &ast.items, &mut services);
    }
    let mut found = Vec::new();
    for (file, ast) in &parsed {
        scan(&ast.items, file, crate_name(file), &services, &mut found);
    }
    found.sort();
    Ok(found)
}

fn service_types(crate_name: &str, items: &[syn::Item], services: &mut BTreeSet<(String, String)>) {
    for item in items {
        match item {
            syn::Item::Impl(block) if block.attrs.iter().any(is_service_attribute) => {
                services.insert((crate_name.to_owned(), type_name(&block.self_ty)));
            }
            syn::Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    service_types(crate_name, items, services);
                }
            }
            _ => {}
        }
    }
}

fn sources(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let crates = root.join("crates");
    for entry in std::fs::read_dir(&crates)? {
        let directory = entry?.path().join("src");
        if directory.is_dir() {
            collect(&directory, &mut files)?;
        }
    }
    files.sort();
    Ok(files)
}

fn collect(directory: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

fn scan(
    items: &[syn::Item],
    file: &str,
    crate_name: &str,
    services: &BTreeSet<(String, String)>,
    found: &mut Vec<Rule>,
) {
    let declared = |ty: &str| services.contains(&(crate_name.to_owned(), ty.to_owned()));
    let rule = |kind, item: String| Rule {
        kind,
        file: file.to_owned(),
        item,
    };
    for item in items {
        match item {
            syn::Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    scan(items, file, crate_name, services, found);
                }
            }
            syn::Item::Struct(structure)
                if declared(&structure.ident.to_string()) && !serializes(&structure.attrs) =>
            {
                for (index, field) in structure.fields.iter().enumerate() {
                    if !outward(&field.vis) {
                        continue;
                    }
                    let name = match &field.ident {
                        Some(ident) => ident.to_string(),
                        None => index.to_string(),
                    };
                    found.push(rule(
                        Kind::RustOnlyField,
                        format!("{}::{name}", structure.ident),
                    ));
                }
            }
            syn::Item::Impl(block) => {
                let ty = type_name(&block.self_ty);
                let service = block.attrs.iter().any(is_service_attribute);
                for method in &block.items {
                    let syn::ImplItem::Fn(method) = method else {
                        continue;
                    };
                    if service {
                        if method
                            .attrs
                            .iter()
                            .any(|attr| is_service_attribute(attr) && skips(attr))
                        {
                            found.push(rule(
                                Kind::ServiceSkip,
                                format!("{ty}::{}", method.sig.ident),
                            ));
                        }
                    } else if declared(&ty)
                        && outward(&method.vis)
                        && method.sig.receiver().is_some()
                        && !installs_part_generator(file, &ty, &method.sig)
                    {
                        found.push(rule(
                            Kind::RustOnlyMethod,
                            format!("{ty}::{}", method.sig.ident),
                        ));
                    }
                }
                if block
                    .trait_
                    .as_ref()
                    .and_then(|(_, path, _)| path.segments.last())
                    .is_some_and(|segment| segment.ident == "HostDispatch")
                {
                    found.push(rule(Kind::HostDispatch, ty.clone()));
                }
                if block.trait_.is_none() && ty == "Session" {
                    for method in &block.items {
                        let syn::ImplItem::Fn(method) = method else {
                            continue;
                        };
                        let named_line = method.sig.inputs.iter().any(|input| {
                            matches!(input, syn::FnArg::Typed(typed)
                                if matches!(&*typed.pat, syn::Pat::Ident(ident) if ident.ident == "branch"))
                        });
                        if named_line {
                            found.push(rule(
                                Kind::SessionForwarding,
                                format!("Session::{}", method.sig.ident),
                            ));
                        }
                    }
                }
            }
            syn::Item::Struct(item)
                if matches!(item.vis, syn::Visibility::Public(_)) && item.ident == "Branch" =>
            {
                found.push(rule(Kind::BranchType, "Branch".into()));
            }
            syn::Item::Enum(item)
                if matches!(item.vis, syn::Visibility::Public(_)) && item.ident == "Branch" =>
            {
                found.push(rule(Kind::BranchType, "Branch".into()));
            }
            _ => {}
        }
    }
}

fn installs_part_generator(file: &str, ty: &str, method: &syn::Signature) -> bool {
    if file != "crates/dim-agent-runtime/src/parts.rs"
        || ty != "PartRegistry"
        || method.ident != "register"
    {
        return false;
    }
    let Some(syn::FnArg::Typed(generator)) = method.inputs.last() else {
        return false;
    };
    let syn::Type::ImplTrait(generator) = &*generator.ty else {
        return false;
    };
    let creates_part: syn::TypeParamBound =
        syn::parse_quote!(Fn(&Mount<'_>) -> Result<Option<Box<dyn DynPlugin>>, Error>);
    generator.bounds.iter().any(|bound| *bound == creates_part)
}

fn crate_name(file: &str) -> &str {
    file.strip_prefix("crates/")
        .and_then(|rest| rest.split_once('/'))
        .map(|(name, _)| name)
        .unwrap_or(file)
}

fn serializes(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("derive")
            && attr
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|derives| {
                    derives.iter().any(|derive| {
                        derive
                            .segments
                            .last()
                            .is_some_and(|segment| segment.ident == "Serialize")
                    })
                })
    })
}

fn outward(visibility: &syn::Visibility) -> bool {
    match visibility {
        syn::Visibility::Public(_) => true,
        syn::Visibility::Restricted(restricted) => restricted.path.is_ident("crate"),
        syn::Visibility::Inherited => false,
    }
}

fn is_service_attribute(attr: &syn::Attribute) -> bool {
    path_is_service(attr.path())
}

fn path_is_service(path: &syn::Path) -> bool {
    let segments: Vec<String> = path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect();
    matches!(segments.as_slice(), [service] if service == "service")
        || matches!(segments.as_slice(), [root, service] if root == "rutis" && service == "service")
}

fn skips(attr: &syn::Attribute) -> bool {
    attr.parse_args::<syn::Ident>()
        .is_ok_and(|argument| argument == "skip")
}

fn type_name(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(path) => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_runtime_part_generator_is_outside_the_data_face() {
        let root = std::env::temp_dir().join(format!("dim-access-parts-{}", std::process::id()));
        let source = r#"
            #[service] impl PartRegistry { pub fn register_definition(&self) {} }
            impl PartRegistry {
                pub fn register(
                    &self, generator: impl Fn(&Mount<'_>) -> Result<Option<Box<dyn DynPlugin>>, Error>
                ) {}
                pub fn lookup(&self) {}
            }
        "#;
        let file = "crates/dim-agent-runtime/src/parts.rs";
        let other = "crates/other/src/parts.rs";
        for path in [file, other] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let methods = |path: &str| {
            violations(&root)
                .unwrap()
                .into_iter()
                .filter(|rule| rule.file == path && rule.kind == Kind::RustOnlyMethod)
                .map(|rule| rule.item)
                .collect::<Vec<_>>()
        };
        assert_eq!(methods(file), ["PartRegistry::lookup"]);
        let business = ["PartRegistry::lookup", "PartRegistry::register"];
        assert_eq!(methods(other), business);
        std::fs::write(
            root.join(file),
            source.replace("Box<dyn DynPlugin>", "Order"),
        )
        .unwrap();
        assert_eq!(methods(file), business);
        std::fs::remove_dir_all(root).unwrap();
    }
}
