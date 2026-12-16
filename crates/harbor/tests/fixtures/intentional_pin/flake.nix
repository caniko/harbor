{
  description = "Anonymized consumer with intentional Harbor isolations plus one accidental drift";

  inputs = {
    harbor-rs = {
      url = "github:caniko/harbor-rs/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
      inputs.harbor-meta.url = "git+https://github.com/caniko/harbor-meta.git?ref=trunk&rev=2222222222222222222222222222222222222222";
    };

    harbor-meta.url = "github:caniko/harbor-meta/1111111111111111111111111111111111111111";

    # Separate legacy toolchain pin kept for an old target.
    harbor-rs-legacy.url = "github:caniko/harbor-rs/0000000000000000000000000000000000000000";

    # CI shell only. Its own lock keeps the derivation the prebuild cached.
    ci-runner.url = "github:example/ci-runner/5000000000000000000000000000000000000005";

    docs-archive = {
      url = "github:example/docs-archive/6000000000000000000000000000000000000006";
      # The historical documentation dependency pins an SSH fetch. Keep its exact revision.
      inputs.legacy-lib.inputs.rs-harbor = {
        url = "git+https://github.com/caniko/harbor-rs.git?ref=trunk&rev=3333333333333333333333333333333333333333";
      };
    };

    legacy-app.url = "github:example/legacy-app/7000000000000000000000000000000000000007";

    feature-plugin.url = "github:example/feature-plugin/8000000000000000000000000000000000000008";

    helper-pkg = {
      url = "github:example/helper-pkg/9000000000000000000000000000000000000009";
    };
  };

  outputs = { ... }: { };
}
