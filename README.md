# mbp-power-gui

Monitor de consumo de energia e inventário de hardware em tempo real para **FreeBSD**
(e derivados, como **GhostBSD**), escrito em **Rust** com **[egui](https://github.com/emilk/egui)**.

O app mostra quantos watts a CPU, a memória e a placa de vídeo estão consumindo, quais
programas mais usam CPU e os detalhes do hardware, no estilo do CPU-Z.

<p align="center">
  <img src="screenshot/1.png" alt="Aba Power: consumo por componente, histórico e apps mais ativos" width="900">
</p>

<p align="center">
  <img src="screenshot/2.png" alt="Aba Hardware: processador, placa-mãe, memória e placa de vídeo" width="900">
</p>

---

## Funcionalidades

### ⚡ Aba Power

- **Consumo por componente**, lido direto dos contadores de energia Intel RAPL:
  - Pacote da CPU (total)
  - Núcleos (PP0)
  - GPU integrada (PP1), em CPUs que têm uma
  - Uncore / resto do chip (pacote − núcleos − iGPU)
  - Memória DRAM, em CPUs de servidor quando o BIOS habilita o contador
- **GPU NVIDIA dedicada**, via `nvidia-smi`.
- **Bateria**: taxa de descarga e carga (%), em notebooks com ACPI.
- **Gráfico dos últimos 3 minutos**, com séries que podem ser ligadas e desligadas e valores ao passar o mouse.
- **Top apps ativos**:
  - CPU% com cor por intensidade e sparkline de 60 s por app
  - barra de carga relativa e parcela da máquina
  - estimativa de watts por app
  - tooltip com média e pico
- **Intervalo de amostragem** ajustável de 0,25 a 5 s. Os watts são calculados com o tempo real decorrido.
- **Detecção automática**: só aparecem os cartões que o hardware realmente suporta.

### 🖥 Aba Hardware

| Seção | Informações |
|---|---|
| **Processador** | Nome, fabricante, codinome, família/modelo/stepping, núcleos/threads, faixa de clock, clock atual, TDP, instruções suportadas (SSE, AVX, AES, VT-x…), caches L1/L2/L3 |
| **Placa-mãe / BIOS** | Fabricante, modelo, revisão, chassi, soquetes, fornecedor/versão/data do BIOS, versão SMBIOS |
| **Memória** | Total instalado, utilizável, barra de uso ao vivo (wired / active / laundry / inactive / free) |
| **Placa de vídeo** | Nome, fabricante, IDs PCI, localização, VBIOS, driver. Na NVIDIA também mostra, ao vivo, VRAM, clocks, temperatura, uso, consumo, ventoinha e link PCIe |

O cabeçalho mostra o sistema operacional e a versão (ex.: *GhostBSD 26.3.R15.1p8 · FreeBSD 15.1-RELEASE-p8*).

---

## Requisitos

| | |
|---|---|
| **Sistema** | FreeBSD 13 ou mais novo (testado no FreeBSD 15.1 / GhostBSD 26.3) |
| **Arquitetura** | amd64 (x86_64) |
| **CPU** | Intel com RAPL (Sandy Bridge, de 2011, ou mais nova) para as leituras de energia. As outras abas funcionam em qualquer CPU x86_64 |
| **Rust** | 1.95 ou mais novo (exigido pelo eframe 0.38) |
| **Gráfico** | X11 ou Wayland com OpenGL |
| **Opcional** | Driver NVIDIA + `nvidia-smi`, para os dados da GPU dedicada |

---

## Compilando no FreeBSD / GhostBSD

### 1. Instalar as dependências

```sh
sudo pkg install rust pkgconf libX11 libXcursor libXrandr libXi libxkbcommon mesa-libs wayland
```

> Se preferir o `rustup` em vez do pacote `rust`:
> `sudo pkg install rustup-init && rustup-init`

### 2. Clonar e compilar

```sh
git clone https://github.com/<seu-usuario>/mbp-power-gui.git
cd mbp-power-gui
cargo build --release
```

O binário fica em `target/release/mbp-power-gui`.

### 3. Executar

As abas Hardware e Top apps funcionam como usuário comum:

```sh
./target/release/mbp-power-gui
```

Para as **leituras de energia da CPU (RAPL)**, o driver `cpuctl` precisa estar carregado e o app precisa ter
permissão de leitura em `/dev/cpuctl*`:

```sh
# carregar o driver (até o próximo boot)
sudo kldload cpuctl

# ou carregar sempre no boot
echo 'cpuctl_load="YES"' | sudo tee -a /boot/loader.conf
```

Depois escolha **uma** das opções:

**A) Executar como root (mais simples)**

```sh
sudo -E ./target/release/mbp-power-gui
```

**B) Dar acesso só de leitura a um grupo (recomendado: a interface não roda como root)**

```sh
sudo pw groupadd rapl
sudo pw groupmod rapl -m $USER
```

Adicione em `/etc/devfs.rules`:

```
[localrules=10]
add path 'cpuctl*' mode 0640 group rapl
```

Adicione em `/etc/rc.conf`:

```
devfs_system_ruleset="localrules"
```

Aplique as regras e faça logout/login:

```sh
sudo service devfs restart
```

> ⚠️ Não adicione seu usuário ao grupo `kmem`: esse grupo também lê `/dev/mem` e `/dev/kmem`.

### Instalação opcional

```sh
sudo install -m 755 target/release/mbp-power-gui /usr/local/bin/
```

---

## Linux

> **Ainda não é suportado.** O projeto **não compila no Linux** no estado atual.

O código acessa o hardware por interfaces que só existem no FreeBSD. Um port para Linux precisaria trocar
cada uma delas pelo equivalente:

| Dado | FreeBSD (atual) | Equivalente no Linux |
|---|---|---|
| Energia RAPL | `/dev/cpuctl0` (ioctl `CPUCTL_RDMSR`) | `/sys/class/powercap/intel-rapl:*/energy_uj` ou `/dev/cpu/0/msr` |
| Processos e CPU% | `sysctl kern.proc` (`kinfo_proc`) | `/proc/[pid]/stat` |
| Placa-mãe / BIOS | `kenv smbios.*` | `/sys/class/dmi/id/*` |
| Memória | `sysctl vm.stats.vm.*` | `/proc/meminfo` |
| Bateria | `sysctl hw.acpi.battery.*` | `/sys/class/power_supply/BAT*/` |
| Placas de vídeo | `sysctl dev.vgapci.*` | `/sys/bus/pci/devices/*/` (classe `0x03xxxx`) |
| Clock da CPU | `sysctl dev.cpu.0.freq` | `/sys/devices/system/cpu/cpu0/cpufreq/` |

A interface (egui) e a leitura via CPUID e `nvidia-smi` já são portáveis. Contribuições são bem-vindas.

---

## Segurança

O app foi feito para **apenas ler** o hardware, mesmo quando executado como root:

- **`/dev/cpuctl0` é aberto somente para leitura** (`O_RDONLY`). O kernel do FreeBSD
  (`sys/dev/cpuctl/cpuctl.c`) recusa com `EPERM` escrita em MSR e atualização de microcódigo
  num descritor sem permissão de escrita.
- **Só a operação `CPUCTL_RDMSR` é usada,** e apenas numa lista fixa de MSRs: `0x606`, `0x611`, `0x614`, `0x619`, `0x639`, `0x641`.
- **O app não carrega módulos de kernel.** Se o `cpuctl` não estiver carregado, ele mostra como fazer e tenta de novo sozinho.
- **Nada passa por shell.** Processos, bateria, memória, SMBIOS e PCI são lidos de forma nativa (sysctl, kenv, CPUID).
  A única exceção é o `nvidia-smi`, executado pelo caminho fixo `/usr/local/bin/nvidia-smi`, com argumentos fixos e
  ambiente vazio.
- **O app não acessa `/dev/mem`.** Por isso os detalhes de cada pente de memória (tipo, velocidade, slots) não são exibidos.

> **Sobre a opção B:** membros do grupo `rapl` podem ler qualquer MSR, inclusive os contadores de energia.
> Esses contadores podem vazar informação por canal lateral de consumo
> ([CVE-2020-8694, "PLATYPUS"](https://platypusattack.com/)). Em uma máquina de um único usuário isso é aceitável.

---

## Observações

- **"Est. watts" por app** é uma estimativa: a parcela de CPU do app × o consumo dos núcleos (PP0).
  Não inclui GPU, memória nem uncore.
- **DRAM em placas desktop:** muitos BIOS (ex.: X79) deixam o contador de energia da DRAM desativado.
  Ele fica em 0, e o app esconde esse cartão.
- **Sem bateria ou sem iGPU,** os cartões correspondentes não aparecem.

---

## Estrutura do projeto

```
src/
├── main.rs     # app egui, abas, thread de amostragem, gráfico
├── ui_kit.rs   # tema, cards, sparklines, cartões de métrica, lista de apps
├── msr.rs      # leitura somente-leitura dos MSRs RAPL via cpuctl(4)
├── sys.rs      # helpers de sysctl, bateria, lista de processos
└── hw.rs       # inventário: SO, CPUID, SMBIOS, memória, PCI/GPU, nvidia-smi
```

---

## Origem

O projeto começou como um script `sh` que lia os MSRs RAPL com `cpucontrol` e listava processos com `ps`.
Esta versão faz o mesmo de forma nativa em Rust, com uma interface gráfica e mais informações.
