set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]

pdfium_tag := "chromium/8193"
pdfium_ver := "chromium-8193"
pdfium_win_sha := "7af887b8d1644395b5b2f536c67e58c8901e6cd5d3ae78b6d1aa94e6cb92017f"
pdfium_linux_sha := "36c4e0662cd8189e43a67632dc39ed895ff80d68d51213058f17cc2d186845d3"

default:
    @just --list

fmt:
    cargo fmt --all

[unix]
fetch-pdfium-win:
    @if [ ! -f target/pdfium/{{pdfium_ver}}/win-x64/bin/pdfium.dll ]; then \
        mkdir -p target/pdfium/{{pdfium_ver}}/win-x64 && \
        curl -fsSL "https://github.com/bblanchon/pdfium-binaries/releases/download/{{pdfium_tag}}/pdfium-win-x64.tgz" -o target/pdfium/{{pdfium_ver}}/pdfium-win-x64.tgz && \
        (echo "{{pdfium_win_sha}}  target/pdfium/{{pdfium_ver}}/pdfium-win-x64.tgz" | sha256sum -c - || { rm -f target/pdfium/{{pdfium_ver}}/pdfium-win-x64.tgz; exit 1; }) && \
        tar -xzf target/pdfium/{{pdfium_ver}}/pdfium-win-x64.tgz -C target/pdfium/{{pdfium_ver}}/win-x64 bin/pdfium.dll; \
    fi

[unix]
fetch-pdfium-linux:
    @if [ ! -f target/pdfium/{{pdfium_ver}}/linux-x64/lib/libpdfium.so ]; then \
        mkdir -p target/pdfium/{{pdfium_ver}}/linux-x64 && \
        curl -fsSL "https://github.com/bblanchon/pdfium-binaries/releases/download/{{pdfium_tag}}/pdfium-linux-x64.tgz" -o target/pdfium/{{pdfium_ver}}/pdfium-linux-x64.tgz && \
        (echo "{{pdfium_linux_sha}}  target/pdfium/{{pdfium_ver}}/pdfium-linux-x64.tgz" | sha256sum -c - || { rm -f target/pdfium/{{pdfium_ver}}/pdfium-linux-x64.tgz; exit 1; }) && \
        tar -xzf target/pdfium/{{pdfium_ver}}/pdfium-linux-x64.tgz -C target/pdfium/{{pdfium_ver}}/linux-x64 lib/libpdfium.so; \
    fi

[windows]
fetch-pdfium-win:
    $dll = "target\pdfium\{{pdfium_ver}}\win-x64\bin\pdfium.dll"
    if (Test-Path $dll) { exit 0 }
    New-Item -ItemType Directory -Force -Path "target\pdfium\{{pdfium_ver}}\win-x64" | Out-Null
    $tgz = "target\pdfium\{{pdfium_ver}}\pdfium-win-x64.tgz"
    Invoke-WebRequest -Uri "https://github.com/bblanchon/pdfium-binaries/releases/download/{{pdfium_tag}}/pdfium-win-x64.tgz" -OutFile $tgz
    $hash = (Get-FileHash -Algorithm SHA256 $tgz).Hash.ToLower()
    if ($hash -ne "{{pdfium_win_sha}}") { Remove-Item $tgz -Force -ErrorAction SilentlyContinue; throw "SHA-256 mismatch: $hash" }
    tar -xzf $tgz -C target\pdfium\{{pdfium_ver}}\win-x64 bin/pdfium.dll

build:
    cargo build --workspace --all-targets

build-win: fetch-pdfium-win
    cargo build -p klar-pdf --target x86_64-pc-windows-gnu
    cp target/pdfium/{{pdfium_ver}}/win-x64/bin/pdfium.dll target/x86_64-pc-windows-gnu/debug/pdfium.dll

build-win-release: fetch-pdfium-win
    cargo build -p klar-pdf --release --target x86_64-pc-windows-gnu
    cp target/pdfium/{{pdfium_ver}}/win-x64/bin/pdfium.dll target/x86_64-pc-windows-gnu/release/pdfium.dll

[windows]
install: fetch-pdfium-win
    cargo install --path crates/klar-pdf
    $binDir = Join-Path $env:USERPROFILE ".cargo\bin"
    Copy-Item "target\pdfium\{{pdfium_ver}}\win-x64\bin\pdfium.dll" (Join-Path $binDir "pdfium.dll") -Force

[unix]
install: fetch-pdfium-linux
    cargo install --path crates/klar-pdf
    cp target/pdfium/{{pdfium_ver}}/linux-x64/lib/libpdfium.so "${CARGO_HOME:-$HOME/.cargo}/bin/libpdfium.so"

run *args:
    cargo run -p klar-pdf -- {{args}}

run-win *args: build-win
    ./target/x86_64-pc-windows-gnu/debug/klar-pdf.exe {{args}}

run-win-release *args: build-win-release
    ./target/x86_64-pc-windows-gnu/release/klar-pdf.exe {{args}}

test:
    cargo test --workspace --all-targets -- -q

lint:
    cargo clippy --workspace --all-targets -- -D warnings

check:
    cargo fmt --all --check
    just lint
    just test
