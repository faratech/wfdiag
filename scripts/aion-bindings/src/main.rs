//! Generate projections only. The SDK metadata is supplied at development time.
fn main() {
    let mut args = std::env::args_os().skip(1);
    let kind = args.next().expect("specify preview or retail");
    let output = args.next().expect("supply output Rust path");
    let mut generator = windows_bindgen::builder();
    generator.input_default().full().output(output);
    for path in args {
        generator.input(path);
    }
    if kind == "preview" {
        generator.filters([
            "AionInstructPreview.Text.LanguageModel",
            "AionInstructPreview.Text.LanguageModelResponseStatus",
            "AionInstructPreview.Text.LanguageModelResponseResult",
            "Windows.Foundation.IClosable",
        ]);
    } else if kind == "retail" {
        generator.filters([
            "Microsoft.Windows.AI.Text.LanguageModel::{CreateAsync,GetReadyState,EnsureReadyAsync,GenerateResponseAsync,GetUsablePromptLength,ModelName,ModelVersion}",
            "Microsoft.Windows.AI.Text.LanguageModelOptions::{CreateInstance,Temperature,TopP,TopK}",
            "Microsoft.Windows.AI.Text.LanguageModelResponseStatus",
            "Microsoft.Windows.AI.Text.LanguageModelResponseResult",
            "Microsoft.Windows.AI.AIFeatureReadyState",
            "Microsoft.Windows.AI.AIFeatureReadyResult",
            "Microsoft.Windows.AI.AIFeatureReadyResultState",
            "Windows.Foundation.IClosable",
        ]);
    } else {
        panic!("expected preview or retail");
    }
    generator.write();
}
