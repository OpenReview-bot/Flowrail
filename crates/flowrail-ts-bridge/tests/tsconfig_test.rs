use flowrail_ts_bridge::scip_loader::ScipGraphBuilder;
use flowrail_ts_bridge::tsconfig::TsConfigResolver;
use std::fs;
use std::path::Path;

#[test]
fn test_strip_jsonc_comments() {
    let jsonc = r#"{
        // This is a comment
        "compilerOptions": {
            /* multi-line
               comment */
            "baseUrl": ".",
            "url": "https://example.com/api" // comment after string
        }
    }"#;

    let clean = TsConfigResolver::strip_jsonc_comments(jsonc);
    let parsed: serde_json::Value =
        serde_json::from_str(&clean).expect("Should parse stripped JSON");
    assert_eq!(parsed["compilerOptions"]["baseUrl"].as_str(), Some("."));
    assert_eq!(
        parsed["compilerOptions"]["url"].as_str(),
        Some("https://example.com/api")
    );
}

#[test]
fn test_tsconfig_path_alias_resolution() {
    let tmp_dir =
        std::env::temp_dir().join(format!("flowrail_test_tsconfig_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/modules/checkout")).unwrap();
    fs::create_dir_all(tmp_dir.join("src/modules/payment")).unwrap();

    let tsconfig_content = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"],
                "@payment/*": ["src/modules/payment/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.json"), tsconfig_content).unwrap();

    let checkout_controller = r#"
        import { PaymentService } from '@payment/payment.service';
        import { OrderModel } from '@/modules/checkout/order.model';

        export class CheckoutController {
            constructor(private paymentService: PaymentService) {}
            process(order: OrderModel) {
                this.paymentService.charge();
            }
        }
    "#;
    fs::write(
        tmp_dir.join("src/modules/checkout/checkout.controller.ts"),
        checkout_controller,
    )
    .unwrap();

    let payment_service = r#"
        export class PaymentService {
            charge() {
                // payment logic
            }
        }
    "#;
    fs::write(
        tmp_dir.join("src/modules/payment/payment.service.ts"),
        payment_service,
    )
    .unwrap();

    let order_model = r#"
        export interface OrderModel {
            id: string;
            amount: number;
        }
    "#;
    fs::write(
        tmp_dir.join("src/modules/checkout/order.model.ts"),
        order_model,
    )
    .unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let importing_file = Path::new("src/modules/checkout/checkout.controller.ts");

    // Test resolving @payment/payment.service
    let resolved_payment = resolver
        .resolve_module(&tmp_dir, importing_file, "@payment/payment.service")
        .expect("Should resolve @payment path alias");
    assert_eq!(
        resolved_payment,
        Path::new("src/modules/payment/payment.service.ts")
    );

    // Test resolving @/modules/checkout/order.model
    let resolved_order = resolver
        .resolve_module(&tmp_dir, importing_file, "@/modules/checkout/order.model")
        .expect("Should resolve @/* path alias");
    assert_eq!(
        resolved_order,
        Path::new("src/modules/checkout/order.model.ts")
    );

    // Test building graph with path aliases
    let graph = ScipGraphBuilder::build_from_directory(&tmp_dir).expect("Should build graph");
    assert!(graph.node_count() >= 3);
    assert!(graph.edge_count() >= 2);

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_strip_trailing_commas_preserves_string_contents() {
    let jsonc = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "note": "comma before brace ,} and bracket ,] stay",
            "esc": "a\",} still string",
            "paths": {
                "@/*": ["src/*",],
            },
        },
    }"#;

    let clean =
        TsConfigResolver::strip_trailing_commas(&TsConfigResolver::strip_jsonc_comments(jsonc));
    let parsed: serde_json::Value =
        serde_json::from_str(&clean).expect("Should parse JSONC with trailing commas");
    assert_eq!(
        parsed["compilerOptions"]["note"].as_str(),
        Some("comma before brace ,} and bracket ,] stay")
    );
    assert_eq!(
        parsed["compilerOptions"]["esc"].as_str(),
        Some("a\",} still string")
    );
    assert_eq!(
        parsed["compilerOptions"]["paths"]["@/*"][0].as_str(),
        Some("src/*")
    );
}

#[test]
fn test_tsconfig_trailing_commas_match_strict_equivalent() {
    let base = std::env::temp_dir().join(format!("flowrail_test_trailing_{}", std::process::id()));
    let strict_dir = base.join("strict");
    let jsonc_dir = base.join("jsonc");
    let _ = fs::remove_dir_all(&base);

    for dir in [&strict_dir, &jsonc_dir] {
        fs::create_dir_all(dir.join("src/modules/payment")).unwrap();
        fs::write(
            dir.join("src/modules/payment/payment.service.ts"),
            "export class PaymentService { charge() {} }",
        )
        .unwrap();
    }

    let strict_tsconfig = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"],
                "@payment/*": ["src/modules/payment/*"]
            }
        }
    }"#;
    fs::write(strict_dir.join("tsconfig.json"), strict_tsconfig).unwrap();

    // Same config as JSONC: comments and trailing commas everywhere TypeScript allows them.
    let jsonc_tsconfig = r#"{
        // project config
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"],
                "@payment/*": ["src/modules/payment/*"],
            },
        },
    }"#;
    fs::write(jsonc_dir.join("tsconfig.json"), jsonc_tsconfig).unwrap();

    let strict =
        TsConfigResolver::load_from_workspace(&strict_dir).expect("strict tsconfig should load");
    let jsonc = TsConfigResolver::load_from_workspace(&jsonc_dir)
        .expect("trailing-comma tsconfig should load");

    assert_eq!(jsonc.base_url, strict.base_url);
    assert_eq!(jsonc.paths, strict.paths);

    let importing_file = Path::new("src/app.ts");
    let from_jsonc = jsonc.resolve_module(&jsonc_dir, importing_file, "@payment/payment.service");
    assert_eq!(
        from_jsonc,
        strict.resolve_module(&strict_dir, importing_file, "@payment/payment.service")
    );
    assert_eq!(
        from_jsonc,
        Some(std::path::PathBuf::from(
            "src/modules/payment/payment.service.ts"
        ))
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_malformed_tsconfig_yields_no_resolver() {
    let tmp_dir =
        std::env::temp_dir().join(format!("flowrail_test_malformed_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    fs::write(
        tmp_dir.join("tsconfig.json"),
        "{ \"compilerOptions\": { \"paths\": { ",
    )
    .unwrap();

    assert!(TsConfigResolver::load_from_workspace(&tmp_dir).is_none());

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_clean_specifier_protocols_and_aliases() {
    assert_eq!(
        TsConfigResolver::clean_specifier("npm:@ecommerce/core@^1.0.0"),
        "@ecommerce/core"
    );
    assert_eq!(
        TsConfigResolver::clean_specifier("npm:@ecommerce/core@1.0.0/tax"),
        "@ecommerce/core/tax"
    );
    assert_eq!(
        TsConfigResolver::clean_specifier("npm:lodash@4.17.21"),
        "lodash"
    );
    assert_eq!(
        TsConfigResolver::clean_specifier("npm:date-fns@2.0.0/format"),
        "date-fns/format"
    );
    assert_eq!(
        TsConfigResolver::clean_specifier("workspace:@scope/pkg"),
        "@scope/pkg"
    );
    assert_eq!(
        TsConfigResolver::clean_specifier("./checkout.service"),
        "./checkout.service"
    );
}

#[test]
fn test_monorepo_multi_package_workspace_resolution() {
    let tmp_dir =
        std::env::temp_dir().join(format!("flowrail_test_monorepo_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);

    // Monorepo layout:
    // packages/core
    // packages/tax
    // apps/web
    fs::create_dir_all(tmp_dir.join("packages/core/src/models")).unwrap();
    fs::create_dir_all(tmp_dir.join("packages/tax/src")).unwrap();
    fs::create_dir_all(tmp_dir.join("apps/web/src")).unwrap();

    // 1. packages/core/package.json
    let core_pkg_json = r#"{
        "name": "@ecommerce/core",
        "exports": {
            ".": "./src/index.ts",
            "./models": "./src/models/order.ts"
        }
    }"#;
    fs::write(tmp_dir.join("packages/core/package.json"), core_pkg_json).unwrap();

    let core_index = r#"
        export class CoreService {
            init() { return true; }
        }
    "#;
    fs::write(tmp_dir.join("packages/core/src/index.ts"), core_index).unwrap();

    let core_order_model = r#"
        export interface OrderModel {
            id: string;
            amount: number;
        }
    "#;
    fs::write(
        tmp_dir.join("packages/core/src/models/order.ts"),
        core_order_model,
    )
    .unwrap();

    // 2. packages/tax/package.json
    let tax_pkg_json = r#"{
        "name": "@ecommerce/tax",
        "main": "./src/calculator.ts"
    }"#;
    fs::write(tmp_dir.join("packages/tax/package.json"), tax_pkg_json).unwrap();

    let tax_calculator = r#"
        export class TaxCalculator {
            calculate(amount: number): number {
                return amount * 0.2;
            }
        }
    "#;
    fs::write(
        tmp_dir.join("packages/tax/src/calculator.ts"),
        tax_calculator,
    )
    .unwrap();

    // 3. apps/web/src/checkout.ts importing packages via package names and npm: alias
    let web_checkout = r#"
        import { CoreService } from '@ecommerce/core';
        import { OrderModel } from '@ecommerce/core/models';
        import { TaxCalculator } from 'npm:@ecommerce/tax@^2.0.0';

        export class CheckoutWorkflow {
            constructor(
                private core: CoreService,
                private tax: TaxCalculator
            ) {}

            process(order: OrderModel): number {
                this.core.init();
                return this.tax.calculate(order.amount);
            }
        }
    "#;
    fs::write(tmp_dir.join("apps/web/src/checkout.ts"), web_checkout).unwrap();

    let resolver =
        TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should discover monorepo packages");
    assert!(resolver.packages.contains_key("@ecommerce/core"));
    assert!(resolver.packages.contains_key("@ecommerce/tax"));

    let importing_file = Path::new("apps/web/src/checkout.ts");

    // Test resolving root package: @ecommerce/core -> packages/core/src/index.ts
    let res_core = resolver
        .resolve_module(&tmp_dir, importing_file, "@ecommerce/core")
        .expect("Should resolve @ecommerce/core root package");
    assert_eq!(res_core, Path::new("packages/core/src/index.ts"));

    // Test resolving subpath export: @ecommerce/core/models -> packages/core/src/models/order.ts
    let res_models = resolver
        .resolve_module(&tmp_dir, importing_file, "@ecommerce/core/models")
        .expect("Should resolve @ecommerce/core/models subpath export");
    assert_eq!(res_models, Path::new("packages/core/src/models/order.ts"));

    // Test resolving npm: protocol alias: npm:@ecommerce/tax@^2.0.0 -> packages/tax/src/calculator.ts
    let res_tax = resolver
        .resolve_module(&tmp_dir, importing_file, "npm:@ecommerce/tax@^2.0.0")
        .expect("Should resolve npm: protocol alias for @ecommerce/tax");
    assert_eq!(res_tax, Path::new("packages/tax/src/calculator.ts"));

    // Test end-to-end graph construction over monorepo packages
    let graph =
        ScipGraphBuilder::build_from_directory(&tmp_dir).expect("Should build monorepo graph");
    assert!(graph.node_count() >= 4);
    assert!(graph.edge_count() >= 3);

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_root_relative_specifier_resolution() {
    let tmp_dir =
        std::env::temp_dir().join(format!("flowrail_test_root_rel_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/components")).unwrap();
    fs::create_dir_all(tmp_dir.join("src/views")).unwrap();

    fs::write(
        tmp_dir.join("src/components/button.tsx"),
        "export const Button = () => null;",
    )
    .unwrap();

    let resolver = TsConfigResolver::default();
    let importing_file = Path::new("src/views/home.tsx");

    // Root-relative import "/src/components/button" must resolve inside tmp_dir, NOT at host /src/components/button
    let resolved = resolver
        .resolve_module(&tmp_dir, importing_file, "/src/components/button")
        .expect("Root-relative import should resolve inside workspace");
    assert_eq!(resolved, Path::new("src/components/button.tsx"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_exact_path_alias_beats_wildcard() {
    let tmp_dir =
        std::env::temp_dir().join(format!("flowrail_test_alias_exact_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src")).unwrap();

    // Issue #60 fixture: "@/*" -> "src/*" and "@/util" -> "special.ts", both candidates on disk.
    let tsconfig_content = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"],
                "@/util": ["special.ts"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.json"), tsconfig_content).unwrap();
    fs::write(tmp_dir.join("src/util.ts"), "export const viaWildcard = 1;").unwrap();
    fs::write(tmp_dir.join("special.ts"), "export const viaExact = 2;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let importing_file = Path::new("src/main.ts");

    // TypeScript resolves the exact alias, never the wildcard.
    let resolved = resolver
        .resolve_module(&tmp_dir, importing_file, "@/util")
        .expect("Should resolve @/util");
    assert_eq!(resolved, Path::new("special.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_more_specific_wildcard_alias_wins() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_alias_specific_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/lib")).unwrap();
    fs::create_dir_all(tmp_dir.join("lib")).unwrap();

    let tsconfig_content = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"],
                "@/lib/*": ["lib/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.json"), tsconfig_content).unwrap();
    fs::write(tmp_dir.join("src/lib/util.ts"), "export const generic = 1;").unwrap();
    fs::write(tmp_dir.join("lib/util.ts"), "export const specific = 2;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let importing_file = Path::new("src/main.ts");

    // TypeScript picks the wildcard with the longest prefix ("@/lib/" over "@/").
    let resolved = resolver
        .resolve_module(&tmp_dir, importing_file, "@/lib/util")
        .expect("Should resolve @/lib/util");
    assert_eq!(resolved, Path::new("lib/util.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_path_alias_target_order_and_fallback_preserved() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_alias_fallback_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src")).unwrap();

    let tsconfig_content = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"],
                "@/util": ["missing.ts", "special.ts"],
                "@/thing": ["gone.ts"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.json"), tsconfig_content).unwrap();
    fs::write(tmp_dir.join("src/util.ts"), "export const viaWildcard = 1;").unwrap();
    fs::write(tmp_dir.join("special.ts"), "export const viaExact = 2;").unwrap();
    fs::write(tmp_dir.join("src/thing.ts"), "export const thing = 3;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let importing_file = Path::new("src/main.ts");

    // Within the winning exact pattern, targets are probed in declaration order.
    let resolved = resolver
        .resolve_module(&tmp_dir, importing_file, "@/util")
        .expect("Should resolve @/util via second exact target");
    assert_eq!(resolved, Path::new("special.ts"));

    // When the exact pattern's only target is missing, the wildcard still applies.
    let resolved = resolver
        .resolve_module(&tmp_dir, importing_file, "@/thing")
        .expect("Should resolve @/thing via wildcard fallback");
    assert_eq!(resolved, Path::new("src/thing.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_package_prefix_longest_match_priority() {
    let tmp_dir =
        std::env::temp_dir().join(format!("flowrail_test_pkg_priority_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);

    // Packages: @org/core and @org/core-utils
    fs::create_dir_all(tmp_dir.join("packages/core/src")).unwrap();
    fs::create_dir_all(tmp_dir.join("packages/core-utils/src")).unwrap();

    let core_pkg = r#"{"name": "@org/core", "main": "./src/index.ts"}"#;
    fs::write(tmp_dir.join("packages/core/package.json"), core_pkg).unwrap();
    fs::write(
        tmp_dir.join("packages/core/src/index.ts"),
        "export const core = 1;",
    )
    .unwrap();

    let utils_pkg = r#"{"name": "@org/core-utils", "main": "./src/index.ts"}"#;
    fs::write(tmp_dir.join("packages/core-utils/package.json"), utils_pkg).unwrap();
    fs::write(
        tmp_dir.join("packages/core-utils/src/index.ts"),
        "export const utils = 2;",
    )
    .unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).unwrap();
    let importing_file = Path::new("apps/web/index.ts");

    // Subpath or exact import to @org/core-utils must match @org/core-utils, not @org/core
    let res = resolver
        .resolve_module(&tmp_dir, importing_file, "@org/core-utils")
        .expect("Should resolve @org/core-utils");
    assert_eq!(res, Path::new("packages/core-utils/src/index.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_tsconfig_extends_inherits_base_config_options() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_extends_inherit_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/lib")).unwrap();

    // Paths and baseUrl live only in the base config; the root config extends it
    // and declares no compilerOptions of its own.
    let base_content = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.base.json"), base_content).unwrap();
    fs::write(
        tmp_dir.join("tsconfig.json"),
        r#"{ "extends": "./tsconfig.base.json" }"#,
    )
    .unwrap();
    fs::write(tmp_dir.join("src/lib/util.ts"), "export const util = 1;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let resolved = resolver
        .resolve_module(&tmp_dir, Path::new("src/app.ts"), "@/lib/util")
        .expect("Should resolve alias inherited from extended base config");
    assert_eq!(resolved, Path::new("src/lib/util.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_tsconfig_extends_origin_is_declaring_config_dir() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_extends_origin_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("configs/lib")).unwrap();
    fs::create_dir_all(tmp_dir.join("src")).unwrap();

    // Base config lives in configs/: its baseUrl "." and paths targets are
    // relative to configs/, not to the workspace root (tsc origin semantics).
    let base_content = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@lib/*": ["lib/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("configs/tsconfig.base.json"), base_content).unwrap();
    fs::write(
        tmp_dir.join("tsconfig.json"),
        r#"{ "extends": "./configs/tsconfig.base.json" }"#,
    )
    .unwrap();
    fs::write(
        tmp_dir.join("configs/lib/thing.ts"),
        "export const thing = 1;",
    )
    .unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let resolved = resolver
        .resolve_module(&tmp_dir, Path::new("src/app.ts"), "@lib/thing")
        .expect("Should resolve alias relative to the base config's directory");
    assert_eq!(resolved, Path::new("configs/lib/thing.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_tsconfig_extends_child_paths_override_base() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_extends_override_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("configs/shared")).unwrap();
    fs::create_dir_all(tmp_dir.join("configs/lib")).unwrap();
    fs::create_dir_all(tmp_dir.join("src/shared")).unwrap();

    let base_content = r#"{
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@shared/*": ["shared/*"],
                "@lib/*": ["lib/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("configs/tsconfig.base.json"), base_content).unwrap();
    fs::write(
        tmp_dir.join("configs/shared/from-base.ts"),
        "export const b = 1;",
    )
    .unwrap();
    fs::write(tmp_dir.join("configs/lib/thing.ts"), "export const t = 1;").unwrap();
    fs::write(
        tmp_dir.join("src/shared/from-child.ts"),
        "export const c = 1;",
    )
    .unwrap();

    // Child overrides baseUrl and replaces paths wholesale (tsc semantics:
    // a child "paths" option supersedes the base's entire paths map).
    let root_content = r#"{
        "extends": "./configs/tsconfig.base.json",
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@shared/*": ["src/shared/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.json"), root_content).unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let resolved = resolver
        .resolve_module(&tmp_dir, Path::new("src/app.ts"), "@shared/from-child")
        .expect("Should resolve alias through the child's overriding paths");
    assert_eq!(resolved, Path::new("src/shared/from-child.ts"));

    // The base's @lib/* pattern is gone once the child declares its own paths.
    assert!(
        resolver
            .resolve_module(&tmp_dir, Path::new("src/app.ts"), "@lib/thing")
            .is_none(),
        "Child paths must replace the base config's paths wholesale"
    );

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_tsconfig_extends_chain_inherits_base_url() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_extends_chain_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/lib")).unwrap();

    // root -> mid -> base; only the base declares a baseUrl and no config
    // declares paths, so bare specifiers fall back to the inherited baseUrl.
    fs::write(
        tmp_dir.join("tsconfig.base.json"),
        r#"{ "compilerOptions": { "baseUrl": "src" } }"#,
    )
    .unwrap();
    fs::write(
        tmp_dir.join("tsconfig.mid.json"),
        r#"{ "extends": "./tsconfig.base.json" }"#,
    )
    .unwrap();
    fs::write(
        tmp_dir.join("tsconfig.json"),
        r#"{ "extends": "./tsconfig.mid.json" }"#,
    )
    .unwrap();
    fs::write(tmp_dir.join("src/lib/util.ts"), "export const util = 1;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let resolved = resolver
        .resolve_module(&tmp_dir, Path::new("src/app.ts"), "lib/util")
        .expect("Should resolve bare specifier against baseUrl inherited through the chain");
    assert_eq!(resolved, Path::new("src/lib/util.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_tsconfig_extends_array_later_entry_overrides_earlier() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_extends_array_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/a")).unwrap();
    fs::create_dir_all(tmp_dir.join("src/b")).unwrap();

    fs::write(
        tmp_dir.join("tsconfig.a.json"),
        r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@x/*": ["src/a/*"] } } }"#,
    )
    .unwrap();
    fs::write(
        tmp_dir.join("tsconfig.b.json"),
        r#"{ "compilerOptions": { "paths": { "@x/*": ["src/b/*"] } } }"#,
    )
    .unwrap();
    fs::write(
        tmp_dir.join("tsconfig.json"),
        r#"{ "extends": ["./tsconfig.a.json", "./tsconfig.b.json"] }"#,
    )
    .unwrap();
    fs::write(tmp_dir.join("src/a/thing.ts"), "export const a = 1;").unwrap();
    fs::write(tmp_dir.join("src/b/thing.ts"), "export const b = 1;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let resolved = resolver
        .resolve_module(&tmp_dir, Path::new("src/app.ts"), "@x/thing")
        .expect("Should resolve alias from the extends array");
    assert_eq!(resolved, Path::new("src/b/thing.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_tsconfig_extends_cycle_keeps_own_options() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_extends_cycle_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/lib")).unwrap();

    // Mutual extends cycle: loading must terminate with a diagnostic instead
    // of recursing forever, and the root config's own options still apply.
    fs::write(
        tmp_dir.join("tsconfig.base.json"),
        r#"{ "extends": "./tsconfig.json" }"#,
    )
    .unwrap();
    let root_content = r#"{
        "extends": "./tsconfig.base.json",
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.json"), root_content).unwrap();
    fs::write(tmp_dir.join("src/lib/util.ts"), "export const util = 1;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let resolved = resolver
        .resolve_module(&tmp_dir, Path::new("src/app.ts"), "@/lib/util")
        .expect("Should still resolve with the root config's own paths despite the cycle");
    assert_eq!(resolved, Path::new("src/lib/util.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_tsconfig_extends_missing_target_keeps_own_options() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "flowrail_test_extends_missing_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(tmp_dir.join("src/lib")).unwrap();

    let root_content = r#"{
        "extends": "./does-not-exist.json",
        "compilerOptions": {
            "baseUrl": ".",
            "paths": {
                "@/*": ["src/*"]
            }
        }
    }"#;
    fs::write(tmp_dir.join("tsconfig.json"), root_content).unwrap();
    fs::write(tmp_dir.join("src/lib/util.ts"), "export const util = 1;").unwrap();

    let resolver = TsConfigResolver::load_from_workspace(&tmp_dir).expect("Should load tsconfig");
    let resolved = resolver
        .resolve_module(&tmp_dir, Path::new("src/app.ts"), "@/lib/util")
        .expect("Should still resolve with own paths when the extends target is missing");
    assert_eq!(resolved, Path::new("src/lib/util.ts"));

    let _ = fs::remove_dir_all(&tmp_dir);
}
