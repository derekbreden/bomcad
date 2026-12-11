//! `bomcad` — Standalone hardware engineering CLI for 3D CAD geometry queries, studio rendering,
//! BOM/cost/stock planning, project verification checks, and MCP server hosting.

use anyhow::{Context, Result, bail};
use bomcad_mcp::{DEFAULT_MCP_PORT, run_stdio_server, start_http_server};
use bomcad_project::ProjectSession;
use bomcad_render::RenderOptions;
use clap::{Parser, Subcommand};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    name = "bomcad",
    version,
    about = "Standalone hardware engineering CLI — 3D CAD spatial queries, studio rendering, BOM/cost/stock planning, checks & MCP server"
)]
struct Cli {
    /// Path to a local hardware project folder (auto-detects current directory or falls back to the built-in sample product).
    #[arg(long, global = true, value_name = "PATH")]
    project: Option<PathBuf>,

    /// Always open the built-in Bench Valve Module (BVM-0001) sample product.
    #[arg(long, global = true)]
    sample: bool,

    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print project overview, models list, and verification check counts.
    Overview,

    /// List BOM parts/materials (and optionally 3D solids).
    Parts {
        /// Case-insensitive filter matching ID, description, alias, or solid name.
        #[arg(long)]
        query: Option<String>,
        /// Filter by material kind (assembly, manufactured, purchased, tooling).
        #[arg(long)]
        kind: Option<String>,
        /// Filter by acquisition group (print_plate, made_to_order, off_the_shelf, assembly, tooling).
        #[arg(long)]
        acquisition: Option<String>,
        /// Also list 3D solid meshes from the model.
        #[arg(long)]
        solids: bool,
        /// Optional 3D model key when listing solids.
        #[arg(long)]
        model: Option<String>,
    },

    /// Inspect world bounds, size, triangles, volume, and surface area of a 3D solid.
    Where {
        /// Solid name, body name, or material ID.
        solid: String,
        /// Optional 3D model key.
        #[arg(long)]
        model: Option<String>,
    },

    /// Measure exact minimum triangle-to-triangle clearance between two 3D solids.
    Gap {
        solid_a: String,
        solid_b: String,
        #[arg(long)]
        model: Option<String>,
    },

    /// Check exact 3D interference/overlap and penetration depth between two solids.
    Overlap {
        solid_a: String,
        solid_b: String,
        #[arg(long)]
        model: Option<String>,
    },

    /// Cast a 3D pick ray from (ox, oy, oz) along (dx, dy, dz) in world millimeters.
    Ray {
        #[arg(allow_hyphen_values = true)]
        ox: f64,
        #[arg(allow_hyphen_values = true)]
        oy: f64,
        #[arg(allow_hyphen_values = true)]
        oz: f64,
        #[arg(allow_hyphen_values = true)]
        dx: f64,
        #[arg(allow_hyphen_values = true)]
        dy: f64,
        #[arg(allow_hyphen_values = true)]
        dz: f64,
        #[arg(long)]
        model: Option<String>,
        /// Hide solid(s) from the raycast (repeatable).
        #[arg(long = "hide")]
        hidden: Vec<String>,
    },

    /// Slice a 3D cross-section along an axis ('x', 'y', 'z') or custom normal at an offset (mm).
    Section {
        /// Cardinal section plane normal axis (x, y, or z).
        #[arg(long, default_value = "z")]
        axis: String,
        /// Signed offset from scene center in millimeters.
        #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
        offset: f64,
        /// Optional custom plane normal as "nx,ny,nz" (overrides --axis).
        #[arg(long, allow_hyphen_values = true)]
        normal: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },

    /// Render a headless studio PBR / X-ray / section PNG of a 3D scene.
    Render {
        /// Output PNG file path.
        #[arg(long, value_name = "FILE.png")]
        out: PathBuf,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value_t = 960)]
        width: u32,
        #[arg(long, default_value_t = 720)]
        height: u32,
        /// Blueprint X-ray translucent mode.
        #[arg(long)]
        xray: bool,
        #[arg(long, default_value_t = -45.0, allow_hyphen_values = true)]
        azimuth: f32,
        #[arg(long, default_value_t = 35.264, allow_hyphen_values = true)]
        elevation: f32,
        #[arg(long)]
        ortho: bool,
        #[arg(long)]
        no_edges: bool,
        #[arg(long = "only")]
        only_solids: Vec<String>,
        #[arg(long = "hide")]
        hide_solids: Vec<String>,
        #[arg(long = "highlight")]
        highlight_solids: Vec<String>,
        #[arg(long)]
        section_axis: Option<String>,
        #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
        section_offset: f32,
        #[arg(long, default_value_t = 1.0)]
        zoom: f32,
        #[arg(long)]
        transparent: bool,
    },

    /// Compute a live 3D clearance/interference fit between two solids.
    Fit {
        solid_a: String,
        solid_b: String,
        /// Mechanical motion class: static, sliding, or press.
        #[arg(long, default_value = "static")]
        motion: String,
        #[arg(long)]
        model: Option<String>,
    },

    /// Compute BOM, labor, machine time, investment recovery, and Unit 1..N production forecast.
    Cost {
        #[arg(long, default_value = "white")]
        finish: String,
        #[arg(long, default_value_t = 10)]
        horizon: u32,
    },

    /// Compute "What can we build?" capacity, required materials, and stock shortages.
    Build {
        /// Target material or assembly ID (defaults to project root).
        material_id: Option<String>,
        #[arg(long, default_value_t = 1)]
        qty: u32,
        #[arg(long, default_value = "white")]
        finish: String,
    },

    /// List discovered 3D print plates, layers, filament usage, and print times.
    Plates,

    /// Run the full engineering verification check suite across BOM, stock, fits, plates, and guides.
    Check {
        #[arg(long)]
        finish: Option<String>,
        /// Exit with status code 1 if any check fails.
        #[arg(long)]
        strict: bool,
    },

    /// Unified fuzzy search across parts, locations, plates, guides, drawings, fits, and changes.
    Search {
        query: String,
        #[arg(long, default_value = "all")]
        category: String,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },

    /// Host the BOMCAD Model Context Protocol server over stdio or loopback HTTP (127.0.0.1).
    Mcp {
        /// Run JSON-RPC 2.0 over stdin/stdout (for CLI MCP clients).
        #[arg(long, conflicts_with = "http")]
        stdio: bool,
        /// Run the embedded Streamable HTTP server on 127.0.0.1:<port>.
        #[arg(long, conflicts_with = "stdio")]
        http: bool,
        /// TCP port for Streamable HTTP mode.
        #[arg(long, default_value_t = DEFAULT_MCP_PORT)]
        port: u16,
    },
}

fn main() {
    if let Err(err) = run() {
        eprintln!("bomcad error: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let session = open_session(cli.project.as_deref(), cli.sample)?;

    match cli.command {
        Commands::Overview => cmd_overview(&session, cli.json),
        Commands::Parts {
            query,
            kind,
            acquisition,
            solids,
            model,
        } => cmd_parts(
            &session,
            query.as_deref(),
            kind.as_deref(),
            acquisition.as_deref(),
            solids,
            model.as_deref(),
            cli.json,
        ),
        Commands::Where { solid, model } => cmd_where(&session, &solid, model.as_deref(), cli.json),
        Commands::Gap {
            solid_a,
            solid_b,
            model,
        } => cmd_gap(&session, &solid_a, &solid_b, model.as_deref(), cli.json),
        Commands::Overlap {
            solid_a,
            solid_b,
            model,
        } => cmd_overlap(&session, &solid_a, &solid_b, model.as_deref(), cli.json),
        Commands::Ray {
            ox,
            oy,
            oz,
            dx,
            dy,
            dz,
            model,
            hidden,
        } => cmd_ray(
            &session,
            [ox, oy, oz],
            [dx, dy, dz],
            model.as_deref(),
            &hidden,
            cli.json,
        ),
        Commands::Section {
            axis,
            offset,
            normal,
            model,
        } => cmd_section(
            &session,
            &axis,
            offset,
            normal.as_deref(),
            model.as_deref(),
            cli.json,
        ),
        Commands::Render {
            out,
            model,
            width,
            height,
            xray,
            azimuth,
            elevation,
            ortho,
            no_edges,
            only_solids,
            hide_solids,
            highlight_solids,
            section_axis,
            section_offset,
            zoom,
            transparent,
        } => {
            let section_normal = match section_axis.as_deref() {
                Some(ax) => {
                    let n = parse_axis_normal(ax)?;
                    Some([n[0] as f32, n[1] as f32, n[2] as f32])
                }
                None => None,
            };
            let opts = RenderOptions {
                width: width.clamp(16, 4096),
                height: height.clamp(16, 4096),
                azimuth_deg: azimuth,
                elevation_deg: elevation,
                orthographic: ortho,
                xray,
                show_edges: !no_edges,
                only_solids,
                hide_solids,
                highlight_solids,
                section_normal,
                section_offset_mm: section_offset,
                fit_pair: None,
                fit_apart_offset: None,
                caliper_line: None,
                transparent_bg: transparent,
                zoom,
            };
            cmd_render(&session, &out, model.as_deref(), &opts, cli.json)
        }
        Commands::Fit {
            solid_a,
            solid_b,
            motion,
            model,
        } => cmd_fit(
            &session,
            &solid_a,
            &solid_b,
            &motion,
            model.as_deref(),
            cli.json,
        ),
        Commands::Cost { finish, horizon } => cmd_cost(&session, &finish, horizon, cli.json),
        Commands::Build {
            material_id,
            qty,
            finish,
        } => cmd_build(&session, material_id.as_deref(), qty, &finish, cli.json),
        Commands::Plates => cmd_plates(&session, cli.json),
        Commands::Check { finish, strict } => cmd_check(&session, finish.as_deref(), strict, cli.json),
        Commands::Search {
            query,
            category,
            limit,
        } => cmd_search(&session, &query, &category, limit, cli.json),
        Commands::Mcp { stdio, http, port } => cmd_mcp(session, stdio, http, port, cli.json),
    }
}

fn open_session(project: Option<&Path>, force_sample: bool) -> Result<ProjectSession> {
    if force_sample {
        return ProjectSession::open_sample();
    }
    if let Some(dir) = project {
        return ProjectSession::open_folder(dir);
    }
    if let Ok(cwd) = std::env::current_dir()
        && looks_like_project_dir(&cwd)
    {
        return ProjectSession::open_folder(&cwd);
    }
    ProjectSession::open_sample()
}

fn looks_like_project_dir(dir: &Path) -> bool {
    let markers = [
        "bomcad.toml",
        "materials.json",
        "ledger/materials.json",
        "hardware/ledger/materials.json",
        "hardware/ledger/bom.md",
        "ledger/bom.md",
    ];
    markers.iter().any(|rel| dir.join(rel).is_file())
}

macro_rules! print_json {
    ($val:expr) => {{
        println!("{}", serde_json::to_string_pretty($val)?);
        Ok(())
    }};
}

fn parse_axis_normal(axis: &str) -> Result<[f64; 3]> {
    match axis.trim().to_ascii_lowercase().as_str() {
        "x" | "+x" => Ok([1.0, 0.0, 0.0]),
        "-x" => Ok([-1.0, 0.0, 0.0]),
        "y" | "+y" => Ok([0.0, 1.0, 0.0]),
        "-y" => Ok([0.0, -1.0, 0.0]),
        "z" | "+z" => Ok([0.0, 0.0, 1.0]),
        "-z" => Ok([0.0, 0.0, -1.0]),
        other => bail!("Invalid axis '{other}' (expected x, y, or z)"),
    }
}

fn parse_normal_csv(csv: &str) -> Result<[f64; 3]> {
    let parts: Vec<&str> = csv.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        bail!("Expected --normal as 'nx,ny,nz' (got '{csv}')");
    }
    let nx: f64 = parts[0].parse().context("invalid nx")?;
    let ny: f64 = parts[1].parse().context("invalid ny")?;
    let nz: f64 = parts[2].parse().context("invalid nz")?;
    Ok([nx, ny, nz])
}

fn cmd_overview(session: &ProjectSession, as_json: bool) -> Result<()> {
    let ov = session.overview();
    if as_json {
        return print_json!(&ov);
    }
    println!(
        "{} ({})",
        ov.name,
        if ov.is_sample {
            "built-in sample"
        } else {
            "local project"
        }
    );
    println!("Root:          {}", ov.root_path);
    println!(
        "Default model: {}",
        ov.default_model_key.as_deref().unwrap_or("none")
    );
    println!(
        "Catalog:       {} materials ({} parts) · {} plates · {} changes · {} guides · {} drawings · {} fits",
        ov.stats.materials_count,
        ov.stats.parts_count,
        ov.stats.plates_count,
        ov.stats.changes_count,
        ov.stats.guides_count,
        ov.stats.drawings_count,
        ov.stats.fits_count
    );
    println!(
        "Checks:        {} pass · {} warn · {} fail",
        ov.stats.checks_passed, ov.stats.checks_warn, ov.stats.checks_fail
    );
    if !ov.models_list.is_empty() {
        println!("\nModels ({}):", ov.models_list.len());
        for m in &ov.models_list {
            println!(
                "  {:<28} {:<10} {}",
                m.key,
                m.material_id.as_deref().unwrap_or("—"),
                m.name
            );
        }
    }
    Ok(())
}

fn cmd_parts(
    session: &ProjectSession,
    query: Option<&str>,
    kind: Option<&str>,
    acquisition: Option<&str>,
    include_solids: bool,
    model: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let parts = session.parts();
    let q_low = query.map(str::to_ascii_lowercase);
    let k_low = kind.map(str::to_ascii_lowercase);
    let a_low = acquisition.map(str::to_ascii_lowercase);

    let materials: Vec<_> = parts
        .materials
        .iter()
        .filter(|m| {
            if let Some(ref k) = k_low
                && m.kind.to_ascii_lowercase() != *k
            {
                return false;
            }
            if let Some(ref a) = a_low
                && m.acquisition_group.to_ascii_lowercase() != *a
            {
                return false;
            }
            if let Some(ref q) = q_low {
                let matched = m.id.to_ascii_lowercase().contains(q)
                    || m.description.to_ascii_lowercase().contains(q)
                    || m.short_name
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(q))
                    || m.aliases
                        .iter()
                        .any(|al| al.to_ascii_lowercase().contains(q));
                if !matched {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    let solids = if include_solids || model.is_some() {
        let scene = session.load_scene(model)?;
        let list: Vec<_> = scene
            .solids
            .iter()
            .filter(|s| {
                if let Some(ref q) = q_low {
                    s.name.to_ascii_lowercase().contains(q)
                        || s.body_name.to_ascii_lowercase().contains(q)
                        || s.material_id
                            .as_deref()
                            .is_some_and(|m| m.to_ascii_lowercase().contains(q))
                } else {
                    true
                }
            })
            .map(|s| {
                json!({
                    "name": s.name,
                    "material_id": s.material_id,
                    "triangles": s.triangle_count(),
                    "vertices": s.positions.len()
                })
            })
            .collect();
        Some((scene.model_key.clone(), list))
    } else {
        None
    };

    if as_json {
        return print_json!(&json!({
            "materials": materials,
            "model_key": solids.as_ref().map(|(k, _)| k),
            "solids": solids.as_ref().map(|(_, s)| s)
        }));
    }

    println!(
        "{:<12} {:<14} {:<14} {:>9}  {}",
        "ID", "KIND", "ACQUISITION", "COST", "DESCRIPTION"
    );
    for m in &materials {
        let cost = m
            .cost
            .as_ref()
            .map(|c| format!("${:.2}", c.rollup_total_usd))
            .unwrap_or_else(|| "—".into());
        println!(
            "{:<12} {:<14} {:<14} {:>9}  {}",
            m.id, m.kind, m.acquisition_group, cost, m.description
        );
    }
    if let Some((model_key, list)) = solids {
        println!("\n3D Solids in '{}' ({}):", model_key, list.len());
        for s in list {
            println!(
                "  {:<26} {:<12} {:>8} tris",
                s["name"].as_str().unwrap_or(""),
                s["material_id"].as_str().unwrap_or("—"),
                s["triangles"].as_u64().unwrap_or(0)
            );
        }
    }
    Ok(())
}

fn cmd_where(
    session: &ProjectSession,
    solid: &str,
    model: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let res = session.where_solid(model, solid)?;
    if as_json {
        return print_json!(&res);
    }
    println!(
        "{} (material: {})",
        res.solid,
        res.material_id.as_deref().unwrap_or("unmatched")
    );
    println!(
        "  Min:          [{:.3}, {:.3}, {:.3}] mm",
        res.min[0], res.min[1], res.min[2]
    );
    println!(
        "  Max:          [{:.3}, {:.3}, {:.3}] mm",
        res.max[0], res.max[1], res.max[2]
    );
    println!(
        "  Center:       [{:.3}, {:.3}, {:.3}] mm",
        res.center[0], res.center[1], res.center[2]
    );
    println!(
        "  Size:         {:.3} x {:.3} x {:.3} mm",
        res.size[0], res.size[1], res.size[2]
    );
    println!(
        "  Mesh:         {} tris · {} verts · {} B-rep faces",
        res.triangles, res.vertices, res.faces
    );
    println!(
        "  Mass props:   volume {:.2} mm^3 · surface area {:.2} mm^2",
        res.volume_mm3, res.surface_area_mm2
    );
    Ok(())
}

fn cmd_gap(
    session: &ProjectSession,
    solid_a: &str,
    solid_b: &str,
    model: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let res = session.measure_gap(model, solid_a, solid_b)?;
    if as_json {
        return print_json!(&res);
    }
    println!(
        "Gap {} <-> {}: {:.4} mm ({})",
        res.solid_a,
        res.solid_b,
        res.distance_mm,
        if res.overlapping { "OVERLAPPING" } else { "clear" }
    );
    println!(
        "  Point A:   [{:.3}, {:.3}, {:.3}] mm",
        res.point_a[0], res.point_a[1], res.point_a[2]
    );
    println!(
        "  Point B:   [{:.3}, {:.3}, {:.3}] mm",
        res.point_b[0], res.point_b[1], res.point_b[2]
    );
    println!(
        "  Direction: [{:.4}, {:.4}, {:.4}]",
        res.direction[0], res.direction[1], res.direction[2]
    );
    Ok(())
}

fn cmd_overlap(
    session: &ProjectSession,
    solid_a: &str,
    solid_b: &str,
    model: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let res = session.check_overlap(model, solid_a, solid_b)?;
    if as_json {
        return print_json!(&res);
    }
    println!(
        "Overlap {} <-> {}: {}",
        res.solid_a,
        res.solid_b,
        if res.overlaps { "INTERFERENCE" } else { "CLEAR" }
    );
    println!(
        "  Intersecting triangle pairs: {}",
        res.intersecting_triangle_pairs
    );
    println!("  Min distance:                {:.4} mm", res.min_distance_mm);
    println!(
        "  Estimated penetration:       {:.4} mm",
        res.estimated_penetration_mm
    );
    if let Some(pt) = res.sample_point {
        println!(
            "  Contact sample:              [{:.3}, {:.3}, {:.3}] mm",
            pt[0], pt[1], pt[2]
        );
    }
    Ok(())
}

fn cmd_ray(
    session: &ProjectSession,
    origin: [f64; 3],
    dir: [f64; 3],
    model: Option<&str>,
    hidden: &[String],
    as_json: bool,
) -> Result<()> {
    let hit = session.raycast(model, origin, dir, hidden)?;
    if as_json {
        return print_json!(&hit);
    }
    match hit {
        Some(h) => {
            println!(
                "Hit {} (material: {}, distance {:.3} mm)",
                h.solid,
                h.material_id.as_deref().unwrap_or("unmatched"),
                h.distance_mm
            );
            println!(
                "  Point:  [{:.3}, {:.3}, {:.3}] mm",
                h.point[0], h.point[1], h.point[2]
            );
            println!(
                "  Normal: [{:.4}, {:.4}, {:.4}]",
                h.normal[0], h.normal[1], h.normal[2]
            );
            if let Some(fi) = h.face_index {
                println!(
                    "  Face:   #{} (source: {})",
                    fi,
                    h.face_source.as_deref().unwrap_or("—")
                );
            }
            if !h.pick_text.is_empty() {
                println!("  Pick:   {}", h.pick_text);
            }
        }
        None => println!("Ray missed all visible solids."),
    }
    Ok(())
}

fn cmd_section(
    session: &ProjectSession,
    axis: &str,
    offset_mm: f64,
    normal_csv: Option<&str>,
    model: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let normal = match normal_csv {
        Some(csv) => parse_normal_csv(csv)?,
        None => parse_axis_normal(axis)?,
    };
    let sec = session.section(model, normal, offset_mm)?;
    if as_json {
        return print_json!(&sec);
    }
    println!(
        "Section plane normal [{:.3}, {:.3}, {:.3}] @ {:+.2} mm",
        sec.normal[0], sec.normal[1], sec.normal[2], sec.offset_mm
    );
    println!(
        "  Origin:       [{:.3}, {:.3}, {:.3}] mm",
        sec.origin[0], sec.origin[1], sec.origin[2]
    );
    println!(
        "  2D bounds:    [{:.2}, {:.2}] .. [{:.2}, {:.2}] mm",
        sec.min_2d[0], sec.min_2d[1], sec.max_2d[0], sec.max_2d[1]
    );
    println!("  Segments:     {}", sec.segments.len());
    println!(
        "  Solids cut ({}): {}",
        sec.solids_cut.len(),
        if sec.solids_cut.is_empty() {
            "none".to_string()
        } else {
            sec.solids_cut.join(", ")
        }
    );
    Ok(())
}

fn cmd_render(
    session: &ProjectSession,
    out: &Path,
    model: Option<&str>,
    opts: &RenderOptions,
    as_json: bool,
) -> Result<()> {
    let png = session.render_png(model, opts)?;
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }
    fs::write(out, &png).with_context(|| format!("Failed to write {}", out.display()))?;
    let model_name = model
        .or_else(|| session.default_model_key())
        .unwrap_or("scene");
    if as_json {
        return print_json!(&json!({
            "out": out.to_string_lossy(),
            "model": model_name,
            "width": opts.width,
            "height": opts.height,
            "xray": opts.xray,
            "bytes": png.len()
        }));
    }
    println!(
        "Rendered '{}' ({}x{}, {:.1} KB) -> {}",
        model_name,
        opts.width,
        opts.height,
        png.len() as f64 / 1024.0,
        out.display()
    );
    Ok(())
}

fn cmd_fit(
    session: &ProjectSession,
    solid_a: &str,
    solid_b: &str,
    motion: &str,
    model: Option<&str>,
    as_json: bool,
) -> Result<()> {
    let (computed, item) = session.compute_live_fit(model, solid_a, solid_b, motion)?;
    if as_json {
        return print_json!(&json!({
            "computed": computed,
            "fit_item": item
        }));
    }
    println!("{}", computed.summary);
    println!(
        "  Status:       {} (overlapping: {})",
        computed.status.to_ascii_uppercase(),
        computed.overlapping
    );
    println!(
        "  Measured:     {:+.4} mm vs recommended {:.4} mm",
        computed.measured_gap_mm, computed.recommended_allowance_mm
    );
    println!(
        "  Pull vector:  [{:.3}, {:.3}, {:.3}] ({:.1} mm)",
        computed.pull_vector[0],
        computed.pull_vector[1],
        computed.pull_vector[2],
        computed.pull_distance_mm
    );
    Ok(())
}

fn cmd_cost(session: &ProjectSession, finish: &str, horizon: u32, as_json: bool) -> Result<()> {
    let dash = session.cost_dashboard(Some(finish), Some(horizon));
    if as_json {
        return print_json!(&dash);
    }
    println!(
        "Cost & Production Plan (finish: {}, horizon: {} units)",
        dash.finish, dash.horizon
    );
    println!(
        "  Parts BOM:    ${:.2} ({} lines, {} unpriced)",
        dash.parts_total_usd, dash.bom_line_count, dash.unpriced_line_count
    );
    println!(
        "  Labor:        ${:.2} ({:.0} min @ ${:.2}/hr)",
        dash.labor_usd, dash.labor_minutes, dash.labor_rate_per_hour
    );
    println!(
        "  Unit cost:    ${:.2} · Sale price ${:.2} · Contribution ${:.2}",
        dash.unit_cost_usd, dash.sale_price_usd, dash.contribution_usd
    );
    println!(
        "  Print time:   {:.1} hr ({:.1} wall hr on {} printer(s))",
        dash.print_hours, dash.print_wall_hours, dash.printers
    );
    if !dash.units.is_empty() {
        println!("\nUnit Forecast:");
        for u in &dash.units {
            println!(
                "  Unit {:>2}: {} (stock {}, short {}, extra parts ${:.2})",
                u.unit,
                if u.ready { "READY" } else { "SHORT" },
                u.counts.stock,
                u.counts.short,
                u.extra_parts_usd
            );
        }
    }
    if !dash.shortages_for_horizon.is_empty() {
        println!(
            "\nShortages over {} units ({}):",
            dash.horizon,
            dash.shortages_for_horizon.len()
        );
        for s in &dash.shortages_for_horizon {
            println!(
                "  - {} ({}): need {:.2} {}, avail {:?}, short {:?}",
                s.name, s.resource_id, s.needed, s.unit, s.available, s.shortfall
            );
        }
    }
    Ok(())
}

fn cmd_build(
    session: &ProjectSession,
    material_id: Option<&str>,
    qty: u32,
    finish: &str,
    as_json: bool,
) -> Result<()> {
    let plan = session.build_plan(material_id, qty.max(1), Some(finish))?;
    if as_json {
        return print_json!(&plan);
    }
    println!(
        "Build Plan: {}x {} ({}, finish: {})",
        plan.quantity, plan.material_id, plan.material_name, plan.finish
    );
    println!(
        "  Status:        {} · Max buildable: {:?}",
        plan.status, plan.max_buildable
    );
    println!("  Summary:       {}", plan.stock_summary);
    println!(
        "  Work:          {:.0} attended min · {:.1} print hr",
        plan.attended_minutes, plan.print_hours
    );
    if !plan.materials_required.is_empty() {
        println!("\nMaterials Required ({}):", plan.materials_required.len());
        for m in &plan.materials_required {
            println!(
                "  {:<12} need {:>6.2} · stock {:>6.2} · make {:>6.2}  {}",
                m.material_id, m.needed, m.from_stock, m.to_make, m.description
            );
        }
    }
    let shorts: Vec<_> = plan
        .resources_required
        .iter()
        .filter(|r| r.short.unwrap_or(0.0) > 1e-6)
        .collect();
    if !shorts.is_empty() {
        println!("\nResource Shortages ({}):", shorts.len());
        for r in shorts {
            println!(
                "  - {} ({}): need {:.2} {}, short {:.2}",
                r.name,
                r.resource_id,
                r.needed,
                r.unit,
                r.short.unwrap_or(0.0)
            );
        }
    }
    Ok(())
}

fn cmd_plates(session: &ProjectSession, as_json: bool) -> Result<()> {
    let plates = session.plates();
    if as_json {
        return print_json!(&plates);
    }
    if plates.is_empty() {
        println!("No print plates discovered in this project.");
        return Ok(());
    }
    println!(
        "{:<24} {:<16} {:>7} {:>8} {:>8}  {}",
        "ID", "FILAMENT", "LAYERS", "TIME", "GRAMS", "LABEL"
    );
    for p in &plates {
        let mins = (p.estimated_seconds / 60.0).round() as u32;
        let time_str = if mins >= 60 {
            format!("{}h{:02}m", mins / 60, mins % 60)
        } else {
            format!("{mins}m")
        };
        let grams_str = p
            .filament_grams
            .map(|g| format!("{g:.1}g"))
            .unwrap_or_else(|| "—".into());
        println!(
            "{:<24} {:<16} {:>7} {:>8} {:>8}  {}",
            p.id, p.filament, p.layers, time_str, grams_str, p.label
        );
    }
    Ok(())
}

fn cmd_check(
    session: &ProjectSession,
    finish: Option<&str>,
    strict: bool,
    as_json: bool,
) -> Result<()> {
    let report = session.checks(finish);
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Project Checks: {} passed · {} warnings · {} failures",
            report.passed, report.warnings, report.failures
        );
        for c in &report.checks {
            println!(
                "  [{:<4}] ({}) {}: {}",
                c.severity.to_ascii_uppercase(),
                c.category,
                c.title,
                c.detail
            );
        }
    }
    if strict && report.failures > 0 {
        bail!("{} project check(s) failed", report.failures);
    }
    Ok(())
}

fn cmd_search(
    session: &ProjectSession,
    query: &str,
    category: &str,
    limit: usize,
    as_json: bool,
) -> Result<()> {
    let has_cat = !category.eq_ignore_ascii_case("all");
    let mut resp = session.search(query, if has_cat { 200 } else { limit });
    if has_cat {
        let cat_low = category.to_ascii_lowercase();
        resp.hits.retain(|h| {
            h.item_type.to_ascii_lowercase().contains(&cat_low)
                || h.category.to_ascii_lowercase().contains(&cat_low)
                || h.badge.to_ascii_lowercase().contains(&cat_low)
        });
        resp.total = resp.hits.len();
        resp.hits.truncate(limit);
    }
    if as_json {
        return print_json!(&resp);
    }
    println!("Search '{}' -> {} hit(s):", resp.query, resp.total);
    for h in &resp.hits {
        println!(
            "  [{:<8}] {} — {} (score {:.1})",
            h.badge, h.title, h.subtitle, h.score
        );
    }
    Ok(())
}

fn cmd_mcp(
    session: ProjectSession,
    stdio: bool,
    _http: bool,
    port: u16,
    as_json: bool,
) -> Result<()> {
    let project_name = session.project_name().to_string();
    let shared = Arc::new(Mutex::new(session));

    if stdio {
        return run_stdio_server(shared, None);
    }

    let handle = start_http_server(shared, port, None)?;
    let bound_port = handle.port();
    let endpoint = handle.endpoint_url();

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "running": true,
                "project": project_name,
                "host": "127.0.0.1",
                "port": bound_port,
                "endpoint_url": endpoint,
                "connect_command": format!("claude mcp add --transport http --scope user bomcad {endpoint}")
            }))?
        );
    } else {
        eprintln!("BOMCAD MCP HTTP server listening on {endpoint}");
        eprintln!("Project: {project_name}");
        eprintln!("Connect Claude Code:");
        eprintln!("  claude mcp add --transport http --scope user bomcad {endpoint}");
        eprintln!("Press Ctrl+C to stop.");
    }

    while handle.is_running() {
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_all_subcommands_and_negative_values() {
        let c1 = Cli::try_parse_from(["bomcad", "--json", "overview"]).expect("parse overview");
        assert!(c1.json);
        assert!(matches!(c1.command, Commands::Overview));

        let c2 = Cli::try_parse_from([
            "bomcad",
            "ray",
            "-50.5",
            "0",
            "20.25",
            "1",
            "-0.5",
            "0",
            "--json",
        ])
        .expect("parse ray with negative numbers");
        assert!(c2.json);
        assert!(matches!(c2.command, Commands::Ray { ox, .. } if (ox + 50.5).abs() < 1e-9));

        let c3 = Cli::try_parse_from([
            "bomcad",
            "render",
            "--out",
            "/tmp/out.png",
            "--azimuth",
            "-45",
            "--elevation",
            "35.264",
            "--xray",
        ])
        .expect("parse render");
        assert!(matches!(
            c3.command,
            Commands::Render {
                xray: true,
                azimuth,
                ..
            } if (azimuth + 45.0).abs() < 1e-4
        ));

        let c4 = Cli::try_parse_from(["bomcad", "section", "--axis", "y", "--offset", "-3.5"])
            .expect("parse section");
        assert!(matches!(
            c4.command,
            Commands::Section { offset, .. } if (offset + 3.5).abs() < 1e-9
        ));

        let c5 = Cli::try_parse_from(["bomcad", "mcp", "--stdio"]).expect("parse mcp --stdio");
        assert!(matches!(c5.command, Commands::Mcp { stdio: true, .. }));

        let c6 = Cli::try_parse_from(["bomcad", "mcp", "--http", "--port", "48271"])
            .expect("parse mcp --http");
        assert!(matches!(
            c6.command,
            Commands::Mcp {
                http: true,
                port: 48271,
                ..
            }
        ));
    }
}
