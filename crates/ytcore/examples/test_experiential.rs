//! Exemplo de teste do cliente Experiential.
//! Execute com: cargo run --example test_experiential
//!
//! Requer a variável de ambiente EXPLABS_API_KEY definida.

use std::env;
use ytcore::llm::{ExperientialClient, EXPLABS_API_KEY_ENV};

fn read_api_key() -> String {
    use std::io::{self, Write};
    print!("Digite sua chave API Experiential: ");
    io::stdout().flush().ok();
    let mut input = String::new();
    io::stdin().read_line(&mut input).ok();
    input.trim().to_string()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Verifica se a chave está definida
    let api_key = env::var(EXPLABS_API_KEY_ENV).ok();

    let client = if let Some(key) = api_key {
        println!("✓ Usando EXPLABS_API_KEY do ambiente");
        ExperientialClient::with_key(key)?
    } else {
        // Pede a chave interativamente
        println!("Variável de ambiente {} não definida.", EXPLABS_API_KEY_ENV);
        println!("Você pode criar uma chave em: https://experientiallabs.ai/settings/api-keys");
        let key = read_api_key();
        if key.is_empty() {
            eprintln!("Chave vazia. Abortando.");
            std::process::exit(1);
        }
        println!("✓ Chave fornecida");
        ExperientialClient::with_key(key)?
    };

    println!("\n📡 Configuração:");
    println!("   Base URL: {}", client.base_url());
    println!("   Modelo:   {}", client.model());

    // Teste simples
    println!("\n🔄 Enviando teste: \"Responda apenas: OK\"");
    let response = client.chat_simple("Responda apenas: OK").await?;

    println!("\n✅ Resposta recebida:");
    println!("   ID:           {}", response.id);
    println!("   Modelo:       {}", response.model);
    println!("   Finish reason: {:?}", response.choices[0].finish_reason);
    println!("   Conteúdo:     {}", response.choices[0].message.content);

    println!("\n📊 Uso de tokens:");
    println!("   Prompt:     {} tokens", response.usage.prompt_tokens);
    println!("   Completion: {} tokens", response.usage.completion_tokens);
    println!("   Total:      {} tokens", response.usage.total_tokens);

    // Teste com system prompt
    println!("\n🔄 Enviando teste com system prompt...");
    let response2 = client
        .chat_with_system(
            "Você é um assistente conciso. Responda em uma frase.",
            "Qual a capital do Brasil?",
        )
        .await?;

    println!("\n✅ Resposta:");
    println!("   {}", response2.choices[0].message.content);
    println!("\n📊 Uso de tokens:");
    println!("   Prompt:     {} tokens", response2.usage.prompt_tokens);
    println!(
        "   Completion: {} tokens",
        response2.usage.completion_tokens
    );
    println!("   Total:      {} tokens", response2.usage.total_tokens);

    println!("\n🎉 Teste concluído com sucesso! O cliente Experiential está funcionando.");
    Ok(())
}
