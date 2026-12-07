//! Actualización automática (Windows). Descarga de la release nueva el
//! instalador (si la app está instalada) o el portable (si se usa suelto),
//! comprueba su SHA-256 con el `SHA256SUMS` de la misma release y lo instala.
//! En Linux y macOS se sigue abriendo la página de la release.

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Instalada con Inno Setup (hay `unins000.exe` junto al programa).
    Installer,
    /// El `.exe` suelto.
    Portable,
}

/// Qué descargar y de dónde.
#[derive(Clone)]
pub struct Plan {
    kind: Kind,
    file: String,
    url: String,
    sums: String,
}

/// Cómo se está usando la app, o `None` si aquí no se actualiza sola.
fn kind() -> Option<Kind> {
    if !cfg!(windows) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    Some(if dir.join("unins000.exe").exists() { Kind::Installer } else { Kind::Portable })
}

/// El archivo de la release que toca, si la release lo trae (junto con `SHA256SUMS`).
pub fn plan(version: &str, assets: &[(String, String)]) -> Option<Plan> {
    let kind = kind()?;
    let file = match kind {
        Kind::Installer => format!("CareOurEyes-{version}-setup.exe"),
        Kind::Portable => format!("CareOurEyes-{version}-portable.exe"),
    };
    let find = |name: &str| assets.iter().find(|(n, _)| n == name).map(|(_, u)| u.clone());
    Some(Plan { url: find(&file)?, sums: find("SHA256SUMS")?, kind, file })
}

/// Descarga el archivo y comprueba su SHA-256. `progress` recibe 0..=100.
pub fn download(plan: &Plan, mut progress: impl FnMut(u32)) -> Result<PathBuf, String> {
    let sums = crate::net::fetch_text(&plan.sums)?;
    let expected = sums
        .lines()
        .find_map(|line| {
            let mut it = line.split_whitespace();
            let hash = it.next()?;
            let name = it.next()?.trim_start_matches('*');
            (name == plan.file).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("SHA256SUMS: {}", plan.file))?;

    let dir = std::env::temp_dir().join("CareOurEyes-update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&plan.file);
    let part = dir.join(format!("{}.part", plan.file));

    let resp = crate::net::download_agent().get(&plan.url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => crate::i18n::tr_args("github_respondio", &[&code.to_string()]),
        e => e.kind().to_string(),
    })?;
    let total: Option<u64> = resp.header("Content-Length").and_then(|v| v.parse().ok());
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let (mut done, mut last) = (0u64, u32::MAX);
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if let Some(total) = total.filter(|t| *t > 0) {
            let pct = ((done * 100) / total).min(100) as u32;
            if pct != last {
                last = pct;
                progress(pct);
            }
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);

    if format!("{:x}", hasher.finalize()) != expected {
        let _ = std::fs::remove_file(&part);
        return Err(crate::i18n::tr("descarga_no_coincide"));
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// Lanza la instalación. Si devuelve `Ok`, la app debe cerrarse ya.
pub fn install(file: &std::path::Path, plan: &Plan) -> Result<(), String> {
    use std::process::Command;
    match plan.kind {
        // Instalación silenciosa; /UPDATE=1 hace que el instalador vuelva a abrir la app.
        Kind::Installer => Command::new(file)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-", "/UPDATE=1"])
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string()),
        // Windows deja renombrar un .exe en uso: se aparta el viejo, se pone el
        // nuevo en su lugar y se abre; el nuevo espera a que este se cierre.
        Kind::Portable => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let old = exe.with_extension("exe.old");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&exe, &old).map_err(|e| e.to_string())?;
            if let Err(e) = std::fs::copy(file, &exe) {
                let _ = std::fs::rename(&old, &exe);
                return Err(e.to_string());
            }
            let _ = std::fs::remove_file(file);
            Command::new(&exe)
                .arg(format!("--updated={}", std::process::id()))
                .spawn()
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    }
}

/// Al arrancar: borra lo que dejó una actualización anterior.
pub fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
    }
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("CareOurEyes-update"));
}
