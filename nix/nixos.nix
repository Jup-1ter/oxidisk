self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.disk-analyzer;
in
{
  options.programs.disk-analyzer = {
    enable = lib.mkEnableOption "Disk Analyzer";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "disk-analyzer.packages.${pkgs.stdenv.hostPlatform.system}.default";
      description = "The Disk Analyzer package to install.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
  };
}
