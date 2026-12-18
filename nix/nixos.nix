self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.oxidisk;
in
{
  options.programs.oxidisk = {
    enable = lib.mkEnableOption "oxidisk";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "oxidisk.packages.${pkgs.stdenv.hostPlatform.system}.default";
      description = "The oxidisk package to install.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
  };
}
