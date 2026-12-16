{
  description = "Anonymized clean single-revision consumer using root follows aliases";

  inputs = {
    core-sdk.url = "github:example/core-sdk/1111111111111111111111111111111111111111";
    harbor-rs.follows = "core-sdk/harbor-rs";
    harbor-meta.follows = "harbor-rs/harbor-meta";

    worker = {
      url = "github:example/worker/2222222222222222222222222222222222222222";
      inputs.harbor-rs.follows = "harbor-rs";
      inputs.harbor-meta.follows = "harbor-meta";
    };
  };

  outputs = { ... }: { };
}
