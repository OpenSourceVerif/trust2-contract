use charon_lib::{export::CrateData, options::SerializationFormat};
use std::{env, path::Path};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let usage = "usage: ullbc-pcg INPUT.ullbc [--function NAME] --output DIRECTORY";
    let (input, options) = args.split_first().ok_or(usage)?;
    let (mut function, mut output) = (None, None);
    let mut options = options.iter();
    while let Some(option) = options.next() {
        let value = options.next().ok_or(usage)?;
        match option.as_str() {
            "--function" if function.is_none() => function = Some(value),
            "--output" if output.is_none() => output = Some(value),
            _ => return Err(usage.into()),
        }
    }
    let output_dir = output.ok_or(usage)?;
    let data = CrateData::deserialize_from_file(Path::new(input), SerializationFormat::Json)?;
    if data.has_errors {
        return Err("Charon reported extraction errors; refusing partial input".into());
    }
    let krate = &data.translated;
    let function = ullbc_pcg::select_function(krate, function.map(String::as_str))?;
    let settings = ullbc_pcg::SolverSettings::from_environment()?;
    let analysis = ullbc_pcg::analyze_function_with_settings(krate, function, settings)?;
    let output = ullbc_pcg::export::write_analysis(krate, &analysis, Path::new(output_dir))?;
    println!(
        "Analyzed {}: {} ULLBC locations → {}/analysis.json",
        output.name,
        output.points.len(),
        output_dir
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("ullbc-pcg: {e}");
        std::process::exit(1);
    }
}
