{
  description = "Romacs - GPU-accelerated Emacs written in Rust with a modern, multithreaded architecture";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

    flake-parts = {
      url = "github:hercules-ci/flake-parts";
      inputs.nixpkgs-lib.follows = "nixpkgs";
    };

    crane.url = "github:ipetkov/crane";

    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    inputs@{ flake-parts, ... }:
    flake-parts.lib.mkFlake { inherit inputs; } {
      # No x86_64-darwin: Nixpkgs 26.11 dropped the system outright, so every
      # advertised contract for it fails to evaluate ("Nixpkgs 26.11 has
      # dropped support for x86_64-darwin"), which took `nix flake check
      # --all-systems` down with it.
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];

      imports = [
        ./nix/modules/overlays.nix
        ./nix/modules/packages.nix
        ./nix/modules/dev-shells.nix
        ./nix/modules/checks.nix
        ./nix/modules/formatter.nix
      ];
    };
}
