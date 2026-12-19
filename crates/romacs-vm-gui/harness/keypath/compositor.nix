# Reuse labwc, wlroots and their build inputs from the repository lock.
{
  system ? builtins.currentSystem,
}:
let
  lock = builtins.fromJSON (builtins.readFile ../../../../flake.lock);
  pin = lock.nodes.${lock.nodes.root.inputs.nixpkgs}.locked;
  source = builtins.fetchTree (removeAttrs pin [ "lastModified" ]);
  pkgs = import source { inherit system; };
in
pkgs.labwc.overrideAttrs (old: {
  patches = (old.patches or [ ]) ++ [ ./capture.patch ];
  buildInputs = old.buildInputs ++ [ pkgs.libglvnd ];
})
