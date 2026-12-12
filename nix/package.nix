{
  crane,
  pkgs,
  rustToolchain,
  source,
  version,
}:
let
  inherit (pkgs) lib;
  craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;
  cargoSrc = lib.cleanSourceWith {
    src = source;
    name = "romacs-cargo-source";
    # Upstream packages under crates/vendor/ build from their C sources and
    # data files too, which the Cargo-only filter would drop.
    filter = path: type: lib.hasInfix "/crates/vendor/" path || craneLib.filterCargoSources path type;
  };
  # The upstream crates under crates/vendor/ alone, so the dependency
  # build that copies them is not rebuilt by every edit of Romacs's own.
  vendorSrc = builtins.path {
    path = source + "/crates/vendor";
    name = "romacs-vendor-crates";
  };
  # VM2 has no legacy video feature forwarding or dump pipeline.
  productionCapabilities = {
    cargoFeatures = [ ];
    videoBackend = "none";
  };
  dependencies = import ./dependencies.nix {
    inherit lib pkgs;
  };
  cargoPackages = [
    "-p"
    "romacs-vm-gui"
    "-p"
    "romacs-vm"
    "-p"
    "romacs-mcp"
    "-p"
    "romacs-mail"
    "-p"
    "romacs-keeper"
    "-p"
    "romacs-remote"
    "-p"
    "romacs-relay"
    "-p"
    "romacs-attach"
  ];
  cargoBuildArgs = lib.concatStringsSep " " ([ "--locked" ] ++ cargoPackages);
  runtimeLibs = dependencies.productionBuildInputs productionCapabilities;
  videoEnabled = builtins.elem "video" productionCapabilities.cargoFeatures;
  gstreamerRuntime = import ./gstreamer-runtime.nix {
    inherit lib pkgs;
    pluginInputs = dependencies.videoPluginInputs;
  };
  # Crates.io sources live read-only in the store. mupdf-sys's build script
  # copies its C tree into OUT_DIR, keeping that mode, then rewrites a copy.
  cargoVendorDir = craneLib.vendorCargoDeps {
    src = cargoSrc;
    overrideVendorCargoPackage =
      package: drv:
      if package.name == "mupdf-sys" then
        drv.overrideAttrs (old: {
          patches = (old.patches or [ ]) ++ [ ./patches/mupdf-sys-writable-build-copies.patch ];
        })
      else
        drv;
  };
  commonArgs = {
    pname = "romacs";
    inherit version cargoVendorDir;
    src = cargoSrc;
    strictDeps = true;
    cargoExtraArgs = cargoBuildArgs;
    nativeBuildInputs = [
      rustToolchain
      pkgs.binutils
      pkgs.pkg-config
      pkgs.llvmPackages.clang
      # libclang and sandbox include paths for bindgen (mupdf-sys).
      pkgs.rustPlatform.bindgenHook
      pkgs.makeWrapper
    ];
    buildInputs = runtimeLibs;
    doCheck = false;
  };
  cargoArtifacts = craneLib.buildDepsOnly (
    commonArgs
    // {
      # Keep dependency artifacts stable across commits. Let buildDepsOnly
      # synthesize its dummy source to avoid import-from-derivation.
      version = "0.0.0";
      # The upstream crates under crates/vendor/ are dependencies (mupdf,
      # tree-sitter, cef): the dummy source keeps their real files.
      extraDummyScript = ''
        rm -rf $out/crates/vendor
        cp -r ${vendorSrc} $out/crates/vendor
        chmod -R +w $out/crates/vendor
      '';
    }
  );
  linuxWrapArgs =
    lib.optionals pkgs.stdenv.hostPlatform.isLinux [
      "--set-default"
      "VK_DRIVER_FILES"
      "$(echo ${pkgs.mesa}/share/vulkan/icd.d/*.json | tr ' ' ':')"
    ]
    ++ lib.optionals (pkgs.stdenv.hostPlatform.isLinux && videoEnabled) [
      "--set-default"
      "GST_PLUGIN_SYSTEM_PATH_1_0"
      gstreamerRuntime.pluginSystemPath
      "--set-default"
      "GST_PLUGIN_SCANNER_1_0"
      gstreamerRuntime.pluginScanner
    ];
  # makeWrapper arguments, as shell words interpolated into postInstall.
  # They configure the editor process itself: its private library path,
  # runtime root, drivers and plugins.
  wrapArgs = [
    "--prefix"
    "LD_LIBRARY_PATH"
    ":"
    "\"${pkgs.lib.makeLibraryPath runtimeLibs}\""
    "--set-default"
    "RUST_LOG"
    "info"
    "--set-default"
    "ROMACS_RUNTIME_ROOT"
    "\"$out/share/romacs\""
  ]
  ++ linuxWrapArgs;
  # Every variable those arguments change.
  wrappedEnvironmentNames = lib.unique (
    lib.concatLists (
      lib.imap0 (
        index: arg:
        lib.optional (builtins.elem arg [
          "--set"
          "--set-default"
          "--unset"
          "--prefix"
          "--suffix"
          "--prefix-each"
          "--suffix-each"
          "--prefix-contents"
          "--suffix-contents"
        ]) (builtins.elemAt wrapArgs (index + 1))
      ) wrapArgs
    )
  );
  # Before changing anything, record what the user's environment held:
  # ROMACS_WRAPPER_ENV lists the changed names and
  # ROMACS_WRAPPER_ORIGINAL_<NAME> holds each one that was set.  Romacs
  # starts `initial-environment' and `process-environment' from that record,
  # so subprocesses inherit the user's environment rather than the editor's
  # private Nix library path.  A name already recorded by an enclosing
  # wrapped launch keeps its first, original value.
  recordOriginalEnvironment = lib.concatMapStrings (name: ''
    case ":''${ROMACS_WRAPPER_ENV-}:" in
      *:${name}:*) ;;
      *)
        if [ -n "''${${name}+x}" ]; then
          export ROMACS_WRAPPER_ORIGINAL_${name}="''${${name}}"
        fi
        export ROMACS_WRAPPER_ENV="''${ROMACS_WRAPPER_ENV:+''${ROMACS_WRAPPER_ENV}:}${name}"
        ;;
    esac
  '') wrappedEnvironmentNames;
in
craneLib.buildPackage (
  commonArgs
  // {
    # The flake is already a content-addressed, Git-filtered source tree. The
    # full tree is required for Lisp/runtime assets; Cargo-only filtering is
    # used solely for the dependency derivation above.
    src = source;
    inherit cargoArtifacts;

    postInstall = ''
      # Helpers the editor finds beside its own binary (invocation-directory),
      # as tools/package-release ships them; none goes through the wrapper.
      for helper in romacs-keeper romacs-mcp romacs-agent-host romacs-mail romacs-remote romacs-relay romacs-attach-tool; do
        install -m 0755 "target/release/$helper" "$out/bin/$helper"
      done
      # Stand-ins for romacs-keeper's integration tests, not programs.
      rm -f "$out"/bin/romacs-keeper-test-*

      mkdir -p "$out/share/romacs"
      cp -r lisp "$out/share/romacs/"
      cp -r etc "$out/share/romacs/"
      mkdir -p "$out/share/romacs/assets"
      cp -r assets/fonts "$out/share/romacs/assets/"

      # GNU Emacs installs this version-independent site-lisp root.
      # Nixpkgs' emacsPackagesFor wrapper composes its generated site-start
      # with the wrapped editor's original file at this exact path.
      mkdir -p "$out/share/emacs/site-lisp"
      printf '%s\n' \
        ';;; site-start.el --- Nix Emacs package compatibility  -*- lexical-binding: t; -*-' \
        ';;; Commentary:' \
        ';; Romacs runtime paths are configured by its executable wrapper.' \
        ';;; Code:' \
        ';;; site-start.el ends here' \
        > "$out/share/emacs/site-lisp/site-start.el"
      printf '%s\n' \
        ';;; subdirs.el --- Nix Emacs package compatibility  -*- lexical-binding: t; -*-' \
        > "$out/share/emacs/site-lisp/subdirs.el"

      mkdir -p \
        "$out/share/applications" \
        "$out/share/icons" \
        "$out/share/info" \
        "$out/share/man"
      ${lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
        bash tools/install-linux-desktop-assets.sh "$out"
      ''}

      # Keep VM2's native CLI name; the desktop command launches the GUI.
      ln -s romacs-vm-gui "$out/bin/romacs"
      ln -s romacs "$out/bin/emacs"

      wrapProgram "$out/bin/romacs-vm-gui" \
        --run ${lib.escapeShellArg recordOriginalEnvironment} \
        ${lib.concatStringsSep " \\\n        " wrapArgs}

      # Refuse to produce a package whose runtime Lisp is not the source's:
      # every lisp/ and etc/ file byte-identical, and the
      # wrapper pointing the binary at it. This once installed 0 of 229.
      bash tools/check-installed-runtime.sh "$out" .
    '';

    passthru = {
      inherit gstreamerRuntime productionCapabilities cargoArtifacts;
      cargoSource = cargoSrc;
      fullSource = source;
    };

    meta = {
      description = "GPU-accelerated Emacs-compatible editor written in Rust";
      homepage = "https://git.thanosapollo.org/romacs";
      license = lib.licenses.gpl3Plus;
      mainProgram = "romacs";
    };
  }
)
