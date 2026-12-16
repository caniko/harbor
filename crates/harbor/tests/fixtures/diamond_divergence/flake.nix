{
  description = "Anonymized consumer with diamond Harbor divergence";

  inputs = {
    harbor-rs.url = "github:caniko/harbor-rs/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    nixpkgs.follows = "harbor-rs/nixpkgs";

    service-a.url = "github:example/service-a/1000000000000000000000000000000000000001";

    framework-b = {
      url = "github:example/framework-b/2000000000000000000000000000000000000002";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    tool-c = {
      url = "github:example/tool-c/3000000000000000000000000000000000000003";
      inputs = {
        harbor-rs.follows = "harbor-rs";
        nixpkgs.follows = "nixpkgs";
      };
    };
  };

  outputs = { ... }: { };
}
