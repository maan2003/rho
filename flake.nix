{
  description = "rho";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    agent-desktop = {
      url = "github:maan2003/niri?ref=rho/agent-desktop";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
    flakebox = {
      url = "github:rustshop/flakebox?rev=cf89db7a3ac6b1431693d17276225ba352e48a5c";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    public-skills = {
      url = "github:maan2003/public-skills";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # cachix's devenv-2.35 Nix: the C API rho-devshell-builder evaluates
    # through, patched with nix/patches/nix-*.patch. Only its packages are
    # used; its development inputs are dropped.
    nix = {
      url = "github:cachix/nix/b9b81726b38469c55b9706d80d37d6c73cc7f76c";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.nixpkgs-regression.follows = "";
      inputs.nixpkgs-23-11.follows = "";
      inputs.flake-parts.follows = "";
      inputs.git-hooks-nix.follows = "";
    };
    selfci = {
      url = "git+https://radicle.dpc.pw/z2tDzYbAXxTQEKTGFVwiJPajkbeDU.git";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.flake-utils.follows = "flake-utils";
      # TODO: temporarily broken because of wild 0.9.0 hackery
      # inputs.flakebox.follows = "flakebox";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      agent-desktop,
      flakebox,
      public-skills,
      nix,
      selfci,
      ...
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [
            flakebox.overlays.default
            (_final: prev: {
              # Semgrep's upper bound lags nixpkgs' compatible PyJWT minor release.
              semgrep = prev.semgrep.overridePythonAttrs (old: {
                pythonRelaxDeps = (old.pythonRelaxDeps or [ ]) ++ [ "pyjwt" ];
              });
            })
          ];
        };
        projectName = "rho";
        # The dev shell's linker. Flakebox's overlay pins wild 0.9.0 and
        # neither wild 0.9.0 nor wild 0.10.0 can be used (see the shellHook);
        # take mold from nixpkgs itself, without the overlay, so it is the
        # wrapped mold and keeps the -rpath flags nix adds.
        moldLinker = nixpkgs.legacyPackages.${system}.mold;
        # Rho's git: the Octo unix-socket transport for git-remote-octo, and
        # the mirror store hook that makes every fetch and clone
        # of a remote URL read a local mirror when RHO_GIT_STORE_SOCKET is
        # set. Agents get this git in the view.
        rhoGit = pkgs.git.overrideAttrs (old: {
          patches = (old.patches or [ ]) ++ [
            ./nix/patches/git-http-unix-socket.patch
            ./nix/patches/git-rho-store.patch
          ];
          # git's own test suite is long and does not exercise the patches;
          # rho-git's tests do.
          doInstallCheck = false;
        });

        # ripgrep defaults for agent commands (RIPGREP_CONFIG_PATH): the path
        # once per file rather than on every match cuts output by a third,
        # and a minified line cannot fill a whole output budget.
        agentRipgreprc = pkgs.writeTextDir "etc/ripgreprc" ''
          --heading
          --max-columns=150
          --max-columns-preview
        '';
        # The agent's base userland: one store path whose bin/ is the
        # agent's PATH. Agents add to it with `nix profile`.
        agentRegistry = pkgs.writeTextDir "etc/nix/registry.json" (
          builtins.toJSON {
            version = 2;
            flakes = [
              {
                from = {
                  type = "indirect";
                  id = "nixpkgs";
                };
                to = {
                  type = "path";
                  path = nixpkgs.outPath;
                  inherit (nixpkgs) narHash lastModified;
                }
                // (if nixpkgs ? rev then { inherit (nixpkgs) rev; } else { });
                exact = true;
              }
            ];
          }
        );
        rhoBash = pkgs.bash.overrideAttrs (old: {
          pname = "rho-bash";
          # Pinned one-shot Bash spare pool, maintained in its own fork.
          src = builtins.fetchGit {
            url = "https://github.com/maan2003/bash.git";
            ref = "rho/pristine-spares";
            rev = "5235dc200be034fea114d99ef74705914920c910";
          };
          # The fork already includes GNU's patch releases.
          patches = [ "${nixpkgs}/pkgs/shells/bash/pgrp-pipe-5.patch" ];
          preConfigure = (old.preConfigure or "") + ''
            touch configure y.tab.c y.tab.h
          '';
          postInstall = (old.postInstall or "") + ''
            ln -s bash "$out/bin/rho-bash"
          '';
        });
        rhoAgentDesktop =
          (agent-desktop.packages.${system}.niri.override {
            libdisplay-info = pkgs.libdisplay-info_0_3;
            withDbus = false;
            withSystemd = false;
            withScreencastSupport = false;
          }).overrideAttrs
            (old: {
              pname = "rho-agent-desktop";
              cargoBuildFlags = [
                "--bin"
                "rho-agent-desktop"
              ];
              nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.makeWrapper ];
              # A headless agent may have no system EGL vendor configuration.
              # Bundle Mesa rather than requiring the user to configure a driver path.
              postInstall = ''
                wrapProgram $out/bin/rho-agent-desktop \
                  --set-default __EGL_VENDOR_LIBRARY_FILENAMES "${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json" \
                  --set-default FONTCONFIG_FILE "${
                    pkgs.makeFontsConf {
                      fontDirectories = [
                        pkgs.dejavu_fonts
                        pkgs.noto-fonts-color-emoji
                      ];
                    }
                  }" \
                  --prefix XCURSOR_PATH : "${pkgs.adwaita-icon-theme}/share/icons" \
                  --set-default XCURSOR_THEME Adwaita
              '';
              passthru = old.passthru // {
                providedSessions = [ ];
              };
              meta = old.meta // {
                description = "Rho agent desktop companion";
                mainProgram = "rho-agent-desktop";
              };
            });
        # `rho-bin`'s base leaves out what a machine would compile for hours
        # before its first agent: the agent desktop, and Nix patched for
        # rho-devshell-builder, which `rho-bin` does not ship either.
        mkAgentBase =
          {
            desktop ? true,
            agentNix ? nixFork,
          }:
          pkgs.buildEnv {
            name = "rho-agent-base";
            # NixOS's core and default system packages (nixos/modules/config/
            # system-path.nix), minus what has no meaning in a view (acl,
            # attr, libcap, mkpasswd, su, libc) and with findutils replaced by
            # Rho's fork (find with deny roots); then Rho's own list.
            paths = [
              rhoGit
              findutils
              (pkgs.lib.lowPrio rhoBash)
              agentNix
            ]
            ++ pkgs.lib.optionals (desktop && pkgs.stdenv.hostPlatform.isLinux) [ rhoAgentDesktop ]
            ++ (with pkgs; [
              bashInteractive
              bzip2
              # Keep small commands from loading the multicall binary's unrelated
              # libraries (notably OpenSSL) on every exec.
              (coreutils-full.override { singleBinary = false; })
              cpio
              curl
              diffutils
              gawk
              getent
              getconf
              gnugrep
              gnupatch
              gnused
              gnutar
              gzip
              xz
              less
              ncurses
              netcat
              procps
              time
              util-linux
              which
              zstd
              perl
              rsync
              strace
              openssh
              ripgrep
              fd
              just
              python3
              uv
              nodejs
              cacert
              agentRegistry
              agentRipgreprc
            ]);
          };
        agentBase = mkAgentBase { };

        # Cargo with a shared, fine-grained build cache: agents' dev shells use
        # it ahead of their own cargo.
        cargoSharedCache = pkgs.rustPlatform.buildRustPackage {
          pname = "cargo-shared-cache";
          version = "0.100.0-6db91010";
          src = pkgs.fetchFromGitHub {
            owner = "maan2003";
            repo = "cargo";
            rev = "6db9101050424551d5a5f73c1dcd4cb778ce27a0";
            hash = "sha256-PUyv2mfLDH7NJh+LkfoI/ZS03E7yHYqPv+EkuLGaOZ0=";
          };
          cargoHash = "sha256-KY2pDD8wNJQvtJtv/Xx0PGvA1cymaBYPkx2BXb1KF8A=";
          cargoBuildFlags = [
            "--package"
            "cargo"
            "--bin"
            "cargo"
          ];
          nativeBuildInputs = [
            pkgs.cmake
            pkgs.pkg-config
          ];
          buildInputs = [
            pkgs.curl
            pkgs.openssl
            pkgs.zlib
          ];
          doCheck = false;
          meta.mainProgram = "cargo";
        };
        findutils = pkgs.rustPlatform.buildRustPackage {
          pname = "findutils";
          version = "0.9.2";
          src = pkgs.fetchFromGitHub {
            owner = "maan2003";
            repo = "findutils";
            rev = "57c86421be36752883eca182ac20ae6307e928ad";
            hash = "sha256-knklzS+tjXlqMBDAtRIL7sC4BE6W6pdZukHmeumuga8=";
          };
          cargoHash = "sha256-40S4WBglCcoo+zS7qf/QzNkpTGRZo3W8hublOnKVxPc=";
          doCheck = false;
        };
        # Rho Font's weights as static fonts: Typst sets a variable font at
        # its default weight only, so bold would not show.
        rhoFontStatic =
          pkgs.runCommand "rho-font-static"
            { nativeBuildInputs = [ (pkgs.python3.withPackages (ps: [ ps.fonttools ])) ]; }
            ''
              mkdir -p $out
              font=${./crates/gui/rho-gui/assets/fonts/rho-font}
              fonttools varLib.instancer $font/RhoFont-Regular.ttf wght=400 -o $out/RhoFont-Regular.ttf
              fonttools varLib.instancer $font/RhoFont-Regular.ttf wght=700 -o $out/RhoFont-Bold.ttf
              fonttools varLib.instancer $font/RhoFont-Italic.ttf wght=400 -o $out/RhoFont-Italic.ttf
              fonttools varLib.instancer $font/RhoFont-Italic.ttf wght=700 -o $out/RhoFont-BoldItalic.ttf
              cp $font/LICENSE.md $out/
            '';
        # What `render_typst` draws with (rho-notebook's rho/tools.py): Typst,
        # the packages an agent may import, at lib/typst/packages, and Rho
        # Font. Nothing is downloaded when it runs.
        rhoTypst = pkgs.typst.passthru.wrapper {
          packages =
            ps: with ps; [
              fletcher_0_5_8
              cetz_0_5_2
              cetz-plot_0_1_4
              lilaq_0_6_0
              chronos_0_3_0
              timeliney_0_4_0
              # Rho's fork, vendor/codly (see its README).
              (pkgs.buildTypstPackage {
                pname = "codly";
                version = "2.0.0";
                src = ./vendor/codly;
                typstDeps = [ elembic_1_1_1 ];
              })
            ];
          fonts = [ rhoFontStatic ];
        };
        rustyV8Archives = {
          x86_64-linux = pkgs.fetchurl {
            url = "https://github.com/denoland/rusty_v8/releases/download/v149.4.0/librusty_v8_simdutf_release_x86_64-unknown-linux-gnu.a.gz";
            hash = "sha256-qjDxmLbnviGI32SY+VBTxMBS8hIDegHywxQU16yoS1M=";
          };
          aarch64-linux = pkgs.fetchurl {
            url = "https://github.com/denoland/rusty_v8/releases/download/v149.4.0/librusty_v8_simdutf_release_aarch64-unknown-linux-gnu.a.gz";
            hash = "sha256-VPd5M2+oXRbqeVD4LTuLMTJq4JushNWXY9ssXOqgCUw=";
          };
          x86_64-darwin = pkgs.fetchurl {
            url = "https://github.com/denoland/rusty_v8/releases/download/v149.4.0/librusty_v8_simdutf_release_x86_64-apple-darwin.a.gz";
            hash = "sha256-GIl8QmcKyYhVB7bU02xd+7nEzBNjHMn8VqbohnS7Nkk=";
          };
          aarch64-darwin = pkgs.fetchurl {
            url = "https://github.com/denoland/rusty_v8/releases/download/v149.4.0/librusty_v8_simdutf_release_aarch64-apple-darwin.a.gz";
            hash = "sha256-1PPs3PF2RqmlcGbUTda2rvrChG+wb9RRuAiwOLiuvnM=";
          };
        };
        rustyV8Archive = rustyV8Archives.${system};
        webrtcPrebuilts = {
          x86_64-linux = pkgs.fetchzip {
            url = "https://github.com/zed-industries/livekit-rust-sdks/releases/download/webrtc-0001d84-4/webrtc-linux-x64-release.zip";
            sha256 = "0hlv1p6fi1lgfdyq8q49gghbqbqnq50icrw7i25g2qwqmpf2jyi7";
          };
          aarch64-linux = pkgs.fetchzip {
            url = "https://github.com/zed-industries/livekit-rust-sdks/releases/download/webrtc-0001d84-4/webrtc-linux-arm64-release.zip";
            sha256 = "07dvljd51w6gaw0s9wy853fgzdszh2jb393x5rcdmvvlck8mbf01";
          };
          x86_64-darwin = pkgs.fetchzip {
            url = "https://github.com/zed-industries/livekit-rust-sdks/releases/download/webrtc-0001d84-4/webrtc-mac-x64-release.zip";
            sha256 = "01zi72i6nvk0lx92g747160bxv4lla908z9y9f8v9i2mwiqky8qd";
          };
          aarch64-darwin = pkgs.fetchzip {
            url = "https://github.com/zed-industries/livekit-rust-sdks/releases/download/webrtc-0001d84-4/webrtc-mac-arm64-release.zip";
            sha256 = "0mlcgqyd9b29cp70c73xwkaydid7n4i9xd3zpcx10ccrlnlzc3ds";
          };
        };
        webrtcPrebuilt = webrtcPrebuilts.${system};
        selfciPkg = selfci.packages.${system}.default;
        selfciMq = selfci.packages.${system}.mq;

        flakeboxLib =
          (flakebox.lib.mkLib pkgs {
            config = {
              github.ci.buildOutputs = [ ".#ci.workspace" ];
              just.importPaths = [ "justfile.custom.just" ];
              just.rules.watch.enable = false;
              toolchain.components = [
                "rustc"
                "cargo"
                "clippy"
                "rust-analyzer"
                "rust-src"
                "llvm-tools"
              ];
            };
          }).overrideScope
            (
              _final: _prev: {
                # Clang 18 cannot compile the new GCC 16 libstdc++ headers.
                defaultClang = pkgs.clang;
                defaultLibClang = pkgs.libclang.lib;
                defaultClangUnwrapped = pkgs.llvmPackages.clang-unwrapped;
              }
            );

        muslToolchains =
          flakeboxLib.mkStdToolchains { }
          // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
            x86_64-musl = flakeboxLib.mkFenixToolchain {
              defaultTarget = "x86_64-unknown-linux-musl";
              stdenv = pkgs.pkgsCross.musl64.stdenv;
              targets = {
                x86_64-musl = flakeboxLib.mkTarget {
                  target = "x86_64-unknown-linux-musl";
                  canUseMold = false;
                  canUseWild = false;
                  args = {
                    nativeBuildInputs = [ pkgs.stdenv.cc ];
                    CC = "${pkgs.stdenv.cc}/bin/cc";
                    CXX = "${pkgs.stdenv.cc}/bin/c++";
                    CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = "${pkgs.pkgsCross.musl64.stdenv.cc}/bin/x86_64-unknown-linux-musl-gcc";
                    CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS = "--cfg tokio_unstable -Cforce-frame-pointers=yes";
                  };
                };
              };
            };
          };

        buildPaths = [
          "Cargo.toml"
          "Cargo.lock"
          ".config/nextest.toml"
          "agent-host"
          "crates"
          "vendor"
        ];

        buildSrc = flakeboxLib.filterSubPaths {
          root = builtins.path {
            name = projectName;
            path = ./.;
          };
          paths = buildPaths;
        };

        # The ghapi sources use upstream's OpenAPI operation machinery.
        # Package its Python dependencies without vendoring their repositories.
        pythonPackages = pkgs.python3.withPackages (
          ps:
          let
            fastcore = ps.buildPythonPackage {
              pname = "fastcore";
              version = "2.2.23";
              pyproject = true;
              src = ps.fetchPypi {
                pname = "fastcore";
                version = "2.2.23";
                hash = "sha256-2IFuQOZXla2iHIBGip5Ni8Pr8SMD+3FRT85zDP9mdO4=";
              };
              build-system = [ ps.setuptools ];
              doCheck = false;
            };
            fasttransport = ps.buildPythonPackage {
              pname = "fasttransport";
              version = "0.0.2";
              pyproject = true;
              src = ps.fetchPypi {
                pname = "fasttransport";
                version = "0.0.2";
                hash = "sha256-aG7l2KVLMUVwTO1prt28YykHbNyEHfD//xFh+T021Xk=";
              };
              build-system = [ ps.setuptools ];
              dependencies = [
                fastcore
                ps.httpx2
              ];
              doCheck = false;
            };
            fastspec = ps.buildPythonPackage {
              pname = "fastspec";
              version = "0.2.5";
              pyproject = true;
              src = ps.fetchPypi {
                pname = "fastspec";
                version = "0.2.5";
                hash = "sha256-pdMq/4osnf19szO5SxEm8/99D+DGGuVNo/IZc5KvP/o=";
              };
              build-system = [ ps.setuptools ];
              dependencies = [
                fastcore
                fasttransport
              ];
              doCheck = false;
            };
            # xdir/ls for exploring notebook objects; packaged from a pinned
            # upstream revision instead of copying the Python sources here.
            pythonLs = ps.buildPythonPackage {
              pname = "python-ls";
              version = "unstable-2026-03-07";
              src = pkgs.fetchFromGitHub {
                owner = "gabrielcnr";
                repo = "python-ls";
                rev = "e84e0c27514708f997ad4fb27b1b0cf56fdac4fe";
                hash = "sha256-DwTTaXJF9IJ/F1LyWLWo29rzOe4xdaM8GU9ysKrSlXA=";
              };
              format = "other";
              dontBuild = true;
              installPhase = ''
                runHook preInstall
                mkdir -p "$out/${pkgs.python3.sitePackages}/python_ls"
                cp python_ls/*.py "$out/${pkgs.python3.sitePackages}/python_ls/"
                runHook postInstall
              '';
            };
            ghapi = ps.buildPythonPackage {
              pname = "ghapi";
              version = "2.1.5-rho";
              src = ./agent-host/rho-notebook/src/ghapi;
              format = "other";
              dontBuild = true;
              installPhase = ''
                runHook preInstall
                mkdir -p "$out/${pkgs.python3.sitePackages}/ghapi"
                cp *.py *.json "$out/${pkgs.python3.sitePackages}/ghapi/"
                runHook postInstall
              '';
              dependencies = [
                fastcore
                fastspec
                fasttransport
              ];
              doCheck = false;
            };
            # Upstream slack_sdk, with its request transport replaced by the
            # host's Slack server; see agent-host/rho-notebook/src/slack_sdk.
            slackSdk = ps.buildPythonPackage {
              pname = "slack-sdk";
              version = "3.45.0";
              pyproject = true;
              src = ps.fetchPypi {
                pname = "slack_sdk";
                version = "3.45.0";
                hash = "sha256-GreURS8ji1nbDYpNNGJj1lGQKIrdU+xnoFdR2OdAJIY=";
              };
              build-system = [ ps.setuptools ];
              dependencies = [ ps.httpx ];
              postInstall = ''
                cp -r ${./agent-host/rho-notebook/src/slack_sdk}/. \
                  "$out/${pkgs.python3.sitePackages}/slack_sdk/"
              '';
              doCheck = false;
            };
            # The client of the host's Notion server; see
            # agent-host/rho-notebook/src/rho_notion.
            # rho2's policy layer over the workset process's native `_rho`;
            # see agent-host/rho-notebook/src/rho.
            rhoPolicy = ps.buildPythonPackage {
              pname = "rho";
              version = "0.1.0";
              src = ./agent-host/rho-notebook/src/rho;
              format = "other";
              dontBuild = true;
              installPhase = ''
                runHook preInstall
                mkdir -p "$out/${pkgs.python3.sitePackages}/rho"
                cp -r *.py *.typ prompt "$out/${pkgs.python3.sitePackages}/rho/"
                runHook postInstall
              '';
              dependencies = [ ps.pyyaml ];
              doCheck = false;
            };
            # Notebook code's `re`; see agent-host/rho-notebook/src/rho_re.
            rhoRe = ps.buildPythonPackage {
              pname = "rho-re";
              version = "0.1.0";
              src = ./agent-host/rho-notebook/src/rho_re;
              format = "other";
              dontBuild = true;
              installPhase = ''
                runHook preInstall
                mkdir -p "$out/${pkgs.python3.sitePackages}/rho_re"
                cp *.py "$out/${pkgs.python3.sitePackages}/rho_re/"
                runHook postInstall
              '';
              dependencies = [ ps.google-re2 ];
              doCheck = false;
            };
            rhoNotion = ps.buildPythonPackage {
              pname = "rho-notion";
              version = "0.1.0";
              src = ./agent-host/rho-notebook/src/rho_notion;
              format = "other";
              dontBuild = true;
              installPhase = ''
                runHook preInstall
                mkdir -p "$out/${pkgs.python3.sitePackages}/rho_notion"
                cp *.py "$out/${pkgs.python3.sitePackages}/rho_notion/"
                runHook postInstall
              '';
              dependencies = [ ps.httpx ];
              doCheck = false;
            };
            # The client of the host's Zulip server; see
            # agent-host/rho-notebook/src/rho_zulip.
            rhoZulip = ps.buildPythonPackage {
              pname = "rho-zulip";
              version = "0.1.0";
              src = ./agent-host/rho-notebook/src/rho_zulip;
              format = "other";
              dontBuild = true;
              installPhase = ''
                runHook preInstall
                mkdir -p "$out/${pkgs.python3.sitePackages}/rho_zulip"
                cp *.py "$out/${pkgs.python3.sitePackages}/rho_zulip/"
                runHook postInstall
              '';
              dependencies = [ ps.httpx ];
              doCheck = false;
            };
          in
          [
            ps.pyyaml
            ps.httpx
            # httpcore 1.0 imports sniffio on every lock and pool operation
            # and falls back to asyncio when the import fails. A failed
            # import is never cached: each one takes the import lock and
            # stats every sys.path entry, which every notebook in the
            # worker process shares, and costs seconds per request under
            # load. Installed, it is imported once.
            ps.sniffio
            ghapi
            pythonLs
            slackSdk
            rhoNotion
            rhoZulip
            rhoPolicy
            rhoRe
          ]
        );
        pythonSitePackages = "${pythonPackages}/${pkgs.python3.sitePackages}";

        # Evaluation in rho-devshell-builder records what the evaluator
        # read; the agent base's `nix develop` takes local flakes' dev shells
        # from the builder's cache.
        nixFork = patchNix nix.packages.${system}.nix;
        # The same for another system, cross-compiled from this one: what
        # `rho-bin` ships rho-devshell-builder with.
        nixForkFor =
          target:
          if target == system then
            nixFork
          else
            # Patched in the package set, so the Nix that builds its manual
            # is too: unpatched, newer Meson cannot build it.
            (import pkgs.path {
              localSystem = system;
              crossSystem = target;
              overlays = [
                nix.overlays.default
                (_final: prev: { nix = patchNix prev.nix; })
              ];
            }).nix;
        patchNix =
          nixPackage:
          (nixPackage.appendPatches [
            ./nix/patches/nix-0001-libexpr-record-what-evaluation-observes-of-local-inp.patch
            ./nix/patches/nix-0002-libstore-BuildEnvironment-toRcScript-C-API.patch
            ./nix/patches/nix-0003-nix-develop-take-a-local-flake-dev-shell-from-RHO_DE.patch
          ]).overrideAllMesonComponents
            (
              _final: prev: {
                # libstore has a source directory named build; keep Meson's build
                # directory separate so newer Meson does not treat sources as outputs.
                mesonBuildDir = "build-meson";
              }
            );

        guiNativeBuildInputs = [
          pkgs.clang
          pkgs.cmake
          pkgs.pkg-config
          pkgs.protobuf
          # Blitz's stylo generates its style properties with Python at
          # build time.
          pkgs.python3
        ];
        # A package set's libraries the workspace links, for the dev shell
        # and the workspace build.
        guiLibraries = p: [
          p.alsa-lib
          p.fontconfig
          p.freetype
          p.glib
          p.libdrm
          p.libgbm
          p.libglvnd
          p.libva
          p.libvpx
          p.libxkbcommon
          p.openssl
          p.vulkan-loader
          p.wayland
        ];
        guiBuildInputs = guiLibraries pkgs;
        guiLibraryPath = pkgs.lib.makeLibraryPath guiBuildInputs;
        # What the `rho` package's binaries link: rho-gui's fontconfig
        # (with the freetype its .pc requires), its chime's ALSA and its
        # browser compositor's xkbcommon, and the agent host's VP8. Here,
        # and for `rho-bin`'s other architecture.
        packageLibraries = p: [
          p.alsa-lib
          p.fontconfig
          p.freetype
          p.libvpx
          p.libxkbcommon
        ];
        # What rho-gui opens at run time rather than links, so its runpath
        # names them: winit's and softbuffer's Wayland or X11, and wgpu's
        # Vulkan loader for the GPU renderer. The loader finds the machine's
        # own driver (Mesa on the laptop) under /run/opengl-driver or
        # /usr/share; without one, rho-gui draws on the CPU.
        guiRuntimeLibraries = p: [
          p.vulkan-loader
          p.libx11
          p.libxcb
          p.libxfixes
          p.libxi
          p.libxkbcommon
          p.wayland
        ];
        # The skills the `rho` package ships at share/rho/skills.
        bundledSkills = [
          "github-workflow"
          "rho-wayland"
          "rho-workstreams"
          "slack"
          "zulip"
          "notion"
          "google"
          "proving-changes"
          "explaining-code"
          "external-agents"
          "visuals"
          "mocks"
        ];
        rhoBin = pkgs.callPackage ./nix/rho-bin {
          agentBase = mkAgentBase {
            desktop = false;
            agentNix = pkgs.nix;
          };
          inherit
            pythonSitePackages
            findutils
            cargoSharedCache
            rhoTypst
            ;
          libraries = packageLibraries pkgs;
          runtimeLibraries = guiRuntimeLibraries pkgs;
        };
        rhoBinBuild =
          target:
          import ./nix/rho-bin/build.nix {
            inherit pkgs webrtcPrebuilts;
            system = target;
            fenix = flakebox.inputs.fenix.packages.${system};
            libraries = packageLibraries;
            skills = bundledSkills;
            nix = nixForkFor target;
          };
        multiBuild = (flakeboxLib.craneMultiBuild { toolchains = muslToolchains; }) (
          craneLib':
          let
            craneLibBase = craneLib'.overrideArgs {
              pname = projectName;
              src = buildSrc;
              nativeBuildInputs = guiNativeBuildInputs ++ [ pkgs.rustPlatform.bindgenHook ];
              # The notebook embeds this CPython; PyO3 links its libpython.
              buildInputs = guiBuildInputs ++ [
                pkgs.python3
                nixFork.dev
              ];
              env.RUSTDOCFLAGS = "-D warnings";
              env.PYO3_PYTHON = "${pythonPackages}/bin/python3";
              env.RHO_PYTHON_SITE_PACKAGES = pythonSitePackages;
              env.PROTOC = "${pkgs.protobuf}/bin/protoc";
              env.OCTO_REMOTE_HTTP = "${rhoGit}/libexec/git-core/git-remote-http";
              env.RHO_AGENT_BASE = "${agentBase}";
              env.RHO_WAYLAND_SWAY = "${pkgs.sway}/bin/sway";
              env.RHO_WAYLAND_SWAYMSG = "${pkgs.sway}/bin/swaymsg";
              env.RHO_WAYLAND_GRIM = "${pkgs.grim}/bin/grim";
              env.RHO_WAYLAND_WTYPE = "${pkgs.wtype}/bin/wtype";
              env.RHO_WAYLAND_VK_DRIVER_FILES = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json";
              env.LK_CUSTOM_WEBRTC = webrtcPrebuilt;
              env.RUSTY_V8_ARCHIVE = rustyV8Archive;
              # Linux AArch64 kernels commonly use either 4 KiB or 16 KiB
              # pages. jemalloc accepts system pages no larger than its
              # build-time page size, so 16 KiB supports both variants.
              # Elsewhere 4 KiB is jemalloc's own default; it is spelled out
              # because env refuses a null.
              env.JEMALLOC_SYS_WITH_LG_PAGE =
                if pkgs.stdenv.hostPlatform.isLinux && pkgs.stdenv.hostPlatform.isAarch64 then "14" else "12";
              CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "--cfg tokio_unstable -Cforce-frame-pointers=yes";
              CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "--cfg tokio_unstable -Cforce-frame-pointers=yes";
            };
            cargoVendorDir = craneLibBase.vendorCargoDeps { };
            # Panic locations and line tables name vendored sources by their
            # path. Remapping it at compile time keeps the vendor directory out
            # of the binaries, so crane need not scrub it out afterwards (a
            # regex pass over every binary that took about a minute).
            rustflags = "--cfg tokio_unstable -Cforce-frame-pointers=yes --remap-path-prefix=${cargoVendorDir}=/cargo-vendor";
            craneLib = craneLibBase.overrideArgs {
              inherit cargoVendorDir;
              CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS = rustflags;
              CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = rustflags;
            };
            packageCargoExtraArgs = "-p rho-cli -p rho-gui -p rho-agent-host -p rho-inference -p rho-devshell-builder -p rho-devshell-daemon -p git-remote-octo";
            # Each copied tree is its own store path: `${buildSrc}/vendor/…`
            # would make the dependency cache depend on every source file,
            # rebuilding all dependencies on any commit.
            vendored =
              dir:
              builtins.path {
                name = "rho-" + builtins.replaceStrings [ "/" ] [ "-" ] dir;
                path = ./. + "/${dir}";
              };
            extraDummyScript = ''
              # Crane stubs every local package while caching workspace
              # dependencies. Registry dependencies need the real APIs of
              # local patches (including iroh and kio for web-transport-iroh),
              # along with their local transitive dependencies.
              rm -rf $out/vendor/noq $out/vendor/pulseaudio-rs
              cp -r --no-preserve=mode,ownership ${vendored "vendor/noq"} $out/vendor/noq
              cp -r --no-preserve=mode,ownership ${vendored "vendor/pulseaudio-rs"} $out/vendor/pulseaudio-rs
              rm -rf $out/vendor/iroh $out/vendor/moq/rs/kio
              cp -r --no-preserve=mode,ownership ${vendored "vendor/iroh"} $out/vendor/iroh
              cp -r --no-preserve=mode,ownership ${vendored "vendor/moq/rs/kio"} $out/vendor/moq/rs/kio
            '';
          in
          rec {
            workspaceDeps = craneLib.buildWorkspaceDepsOnly {
              inherit extraDummyScript;
            };

            # `rho` ships only these binaries. Keeping this cache separate
            # avoids building the workspace-only dependency graphs when users
            # run `nix build .#rho`.
            packageDeps = craneLib.buildDepsOnly {
              inherit extraDummyScript;
              cargoExtraArgs = packageCargoExtraArgs;
            };

            workspace = craneLib.buildWorkspace {
              cargoArtifacts = workspaceDeps;
            };

            package = craneLib.buildPackage {
              cargoArtifacts = packageDeps;
              cargoExtraArgs = packageCargoExtraArgs;
              doCheck = false;
              doNotRemoveReferencesToVendorDir = true;
              env.RHO_BUNDLED_SKILLS_DIR = "${builtins.placeholder "out"}/share/rho/skills";
              env.RHO_FIND_BIN = "${findutils}/bin";
              env.RHO_SHARED_CARGO_BIN = "${cargoSharedCache}/bin";
              env.RHO_TYPST = "${rhoTypst}";
              postInstall = ''
                # The host starts this sibling for every workset.
                test -x "$out/bin/rho-agent-worker"
                mkdir -p $out/share/rho/skills
              ''
              + pkgs.lib.concatMapStrings (skill: ''
                cp -r ${./.agents/skills + "/${skill}"} $out/share/rho/skills/${skill}
              '') bundledSkills
              + ''
                chmod -R u+w $out/share/rho/skills
              ''
              + pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
                ln -s ${rhoAgentDesktop}/bin/rho-agent-desktop $out/bin/rho-agent-desktop
              '';
              postFixup = ''
                patchelf --add-rpath ${pkgs.lib.makeLibraryPath (guiRuntimeLibraries pkgs)} $out/bin/rho-gui
              '';
            };

            tests = craneLib.cargoNextest {
              cargoArtifacts = workspace;
              cargoNextestExtraArgs = "--workspace --show-progress none";
              preBuild = ''
                export NEXTEST_TEST_THREADS=$(nproc)
                if [ "$NEXTEST_TEST_THREADS" -gt 16 ]; then NEXTEST_TEST_THREADS=16; fi
              '';
              nativeBuildInputs = [ pkgs.ripgrep ];
            };

            clippy = craneLib.cargoClippy {
              cargoArtifacts = workspaceDeps;
              cargoClippyExtraArgs = "-- -D warnings";
            };

            workspaceDepsCcov = craneLib.buildDepsOnly {
              pname = "${projectName}-workspace-ccov";
              buildPhaseCargoCommand = ''
                source <(cargo llvm-cov show-env --export-prefix)
                cargo build --locked --workspace --all-targets --profile $CARGO_PROFILE
              '';
              cargoBuildCommand = "dontuse";
              cargoCheckCommand = "dontuse";
              nativeBuildInputs = [ pkgs.cargo-llvm-cov ];
              doCheck = false;
            };

            workspaceCcov = craneLib.buildWorkspace {
              pname = "${projectName}-workspace-ccov";
              cargoArtifacts = workspaceDepsCcov;
              buildPhaseCargoCommand = ''
                source <(cargo llvm-cov show-env --export-prefix)
                cargo build --locked --workspace --all-targets --profile $CARGO_PROFILE
              '';
              nativeBuildInputs = [ pkgs.cargo-llvm-cov ];
              doCheck = false;
            };

            testsCcov = craneLib.mkCargoDerivation {
              pname = "${projectName}-tests-ccov";
              cargoArtifacts = workspaceCcov;
              buildPhaseCargoCommand = ''
                source <(cargo llvm-cov show-env --export-prefix)
                export NEXTEST_TEST_THREADS=$(nproc)
                if [ "$NEXTEST_TEST_THREADS" -gt 16 ]; then NEXTEST_TEST_THREADS=16; fi
                cargo nextest run --locked --workspace --all-targets --cargo-profile $CARGO_PROFILE --show-progress none
                mkdir -p $out
                cargo llvm-cov report --profile $CARGO_PROFILE --lcov --output-path $out/lcov.info
                test -s $out/lcov.info
              '';
              doInstallCargoArtifacts = false;
              nativeBuildInputs = [
                pkgs.cargo-llvm-cov
                pkgs.cargo-nextest
                pkgs.ripgrep
              ];
              doCheck = false;
            };

          }
        );
      in
      {
        packages = {
          default = multiBuild.package;
          rho = multiBuild.package;
          workspace = multiBuild.workspace;
          inherit findutils cargoSharedCache;
        }
        // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          rho-agent-desktop = rhoAgentDesktop;
        }
        // pkgs.lib.optionalAttrs (builtins.elem system rhoBin.meta.platforms) {
          rho-bin = rhoBin;
        }
        // pkgs.lib.optionalAttrs (system == "x86_64-linux") {
          rho-bin-build = rhoBinBuild "aarch64-linux";
          rho-bin-build-x86_64 = rhoBinBuild "x86_64-linux";
        };

        ci = {
          inherit (multiBuild)
            workspace
            clippy
            tests
            workspaceCcov
            testsCcov
            ;
        };

        legacyPackages = multiBuild // {
          inherit
            rhoGit
            agentBase
            rhoBash
            nixFork
            ;
        };

        devShells = flakeboxLib.mkShells {
          channel = "latest";
          components = flakeboxLib.config.toolchain.components ++ [
            "rustc-codegen-cranelift-preview"
          ];
          NEXTEST_SHOW_PROGRESS = "none";
          RHO_LOG = "rho_agent=debug,info";
          RHO_AGENT_BASE = "${agentBase}";
          RHO_PYTHON_SITE_PACKAGES = pythonSitePackages;
          RHO_WAYLAND_SWAY = "${pkgs.sway}/bin/sway";
          RHO_WAYLAND_SWAYMSG = "${pkgs.sway}/bin/swaymsg";
          RHO_WAYLAND_GRIM = "${pkgs.grim}/bin/grim";
          RHO_WAYLAND_WTYPE = "${pkgs.wtype}/bin/wtype";
          RHO_WAYLAND_VK_DRIVER_FILES = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json";
          JEMALLOC_SYS_WITH_LG_PAGE =
            if pkgs.stdenv.hostPlatform.isLinux && pkgs.stdenv.hostPlatform.isAarch64 then "14" else null;
          packages = [
            selfciMq
            pkgs.cargo-nextest
            pkgs.clang
            pkgs.cmake
            pkgs.pkg-config
            pkgs.protobuf
            pkgs.taplo
            nixFork.dev
            selfciPkg
          ]
          ++ guiBuildInputs;
          PROTOC = "${pkgs.protobuf}/bin/protoc";
          LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";
          # Baked into rho-fs-view as they are in the package build.
          RHO_FIND_BIN = "${findutils}/bin";
          RHO_SHARED_CARGO_BIN = "${cargoSharedCache}/bin";
          RHO_TYPST = "${rhoTypst}";
          LD_LIBRARY_PATH = guiLibraryPath;
          NIX_LD_LIBRARY_PATH = guiLibraryPath;
          shellHook = ''
            ${public-skills.packages.${system}.install}/bin/install-maan2003-skills
            # Flakebox sets target-specific RUSTFLAGS (its own wild 0.9.0 plus
            # --compress-debug-sections=zstd), which shadow build.rustflags
            # and [target.x86_64-unknown-linux-gnu] from .cargo/config.toml,
            # so this replaces them outright and has to carry every flag.
            # The linker is mold: wild 0.9.0 compresses the SHF_ALLOC section
            # .debug_gdb_scripts and every optimised binary with line tables
            # then fails to link ("Insufficient space allocated to section
            # .debug_gdb_scripts"), and wild 0.10.0 lays a large binary out
            # so that the PT_DYNAMIC program header's offset is sixteen bytes
            # short of the .dynamic section and the binary does not start.
            # The tokio_unstable and frame-pointer flags are what
            # dial9-tokio-telemetry and CPU stack capture need.
            export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=--ld-path=${moldLinker}/bin/mold -C link-arg=-Wl,--compress-debug-sections=zstd --cfg tokio_unstable -Cforce-frame-pointers=yes"
            export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="--cfg tokio_unstable -Cforce-frame-pointers=yes"
            export NEXTEST_TEST_THREADS=$(nproc)
            if [ "$NEXTEST_TEST_THREADS" -gt 16 ]; then NEXTEST_TEST_THREADS=16; fi
          '';
        };
      }
    );
}
