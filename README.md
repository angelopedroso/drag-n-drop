# Drag n drop

Prateleira temporária feita em Rust e Tauri para Windows 10 e 11 x64. A interface acompanha o tema do Windows.

## Uso

Extraia o pacote portátil completo antes de abrir o executável. No pacote GNU, mantenha `WebView2Loader.dll` na mesma pasta do aplicativo.

1. Execute o **Drag n drop**. O ícone fica na bandeja do Windows.
2. Arraste arquivos, pastas, imagens ou links até a caixa **Solte seus itens aqui**. A caixa aparece no monitor do arrasto e some quando você solta.
3. Pressione **Ctrl+Alt+Espaço** para abrir a lista e use **Arrastar todos** para levar o lote até o destino. Você pode selecionar algumas linhas com **Ctrl+clique** ou **Shift+clique** e arrastar só a seleção.

O menu de configurações da prateleira controla **Mostrar ao arrastar**. **Delete** remove a seleção, **Limpar** esvazia a prateleira e **Esc** oculta a janela. Use **Sair do Drag n drop** na bandeja para encerrar a sessão.

Arquivos e pastas locais são referenciados nos caminhos originais. Imagens e arquivos virtuais recebidos por conteúdo ficam temporariamente no disco. Links HTTP ou HTTPS podem ser entregues como atalhos `.url` ou, quando a seleção contém apenas links, como texto em destinos compatíveis.

Se o aplicativo de origem não sinalizar o início do arrasto, abra a prateleira pelo atalho antes de soltar. O armazenamento de arquivos virtuais recebe até 64 MiB por item e 128 MiB por lote.

## Compilar

Use Rust estável, o Microsoft Edge WebView2 Runtime e o toolchain MSVC recomendado para desenvolvimento com Tauri no Windows. [Pré-requisitos do Tauri](https://v2.tauri.app/start/prerequisites/)

```powershell
cd src-tauri
cargo test --locked --features custom-protocol
cargo build --release --locked --features custom-protocol
```

O executável fica em `src-tauri\target\release\drag-n-drop.exe`. O build incorpora os arquivos de `ui/` e roda sem servidor local.

## Arquitetura

O agregado `Shelf` mantém identidade, ordem e deduplicação. `ShelfService` implementa os casos de uso e depende da porta `TemporaryFiles`. O adaptador `SessionFiles` implementa essa porta, e o adaptador Windows integra a transferência OLE, o atalho global e a interface Tauri.
