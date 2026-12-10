mock_provider "cloudflare" {}

variables {
  account_id = "fedcba9876543210fedcba9876543210"
  zone_id    = "0123456789abcdef0123456789abcdef"
}

run "cache_only_the_production_runtime" {
  command = plan
  plan_options {
    target = [cloudflare_ruleset.cache]
  }

  assert {
    condition = (
      cloudflare_ruleset.cache.zone_id == var.zone_id &&
      cloudflare_ruleset.cache.kind == "zone" &&
      cloudflare_ruleset.cache.phase == "http_request_cache_settings"
    )
    error_message = "Apply the rule at the zone's cache settings entry point."
  }

  assert {
    condition = anytrue([
      for rule in cloudflare_ruleset.cache.rules : (
        rule.enabled &&
        rule.action == "set_cache_settings" &&
        rule.action_parameters.cache &&
        rule.expression == "http.host eq \"pancake.penukonda.me\" and starts_with(http.request.uri.path, \"/runtime/\")"
      ) if rule.ref == "pancake_runtime_cache"
    ])
    error_message = "Enable caching only for /runtime/ on the Pancake production hostname."
  }

  assert {
    condition = anytrue([
      for rule in cloudflare_ruleset.cache.rules : (
        rule.action_parameters.edge_ttl.mode == "bypass_by_default" &&
        rule.action_parameters.browser_ttl.mode == "respect_origin"
      ) if rule.ref == "pancake_runtime_cache"
    ])
    error_message = "Use the Pages cache headers at the edge and in the browser. Bypass the edge cache if the header is absent."
  }

  assert {
    condition = anytrue([
      for rule in cloudflare_ruleset.cache.rules : (
        rule.action_parameters.edge_ttl.status_code_ttl[0].status_code_range.from == 400 &&
        rule.action_parameters.edge_ttl.status_code_ttl[0].status_code_range.to == 599 &&
        rule.action_parameters.edge_ttl.status_code_ttl[0].value == -1
      ) if rule.ref == "pancake_runtime_cache"
    ])
    error_message = "Exclude missing assets and server errors from the edge cache."
  }
}
