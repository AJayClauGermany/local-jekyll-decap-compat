//! A Liquid interpreter with the semantics of Ruby Liquid 4 as configured by
//! Jekyll: unknown variables are nil, type mismatches are not fatal, `include`
//! takes `key=value` parameters and assignments leak out of includes.

mod filters;
pub mod parse;
mod render;
pub mod time;

pub use filters::{absolute_url, escape_html, escape_once, is_absolute, percent_encode, relative_url, slugify, strip_html};
pub use parse::{parse, Template};
pub use render::{Ctx, Host};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;
    use anyhow::{bail, Result};
    use std::sync::Arc;

    struct Bare;

    impl Host for Bare {
        fn include(&self, name: &str) -> Result<Arc<Template>> {
            Ok(Arc::new(parse(match name {
                "set.html" => "{%- comment -%} x {%- endcomment -%}\n\n{% assign url = include.src %}\n\n{%- if url -%}\n  {% unless url contains ':' %}\n {% assign url = 'u' | append: url %}\n  {% endunless %}\n{%- endif -%}\n\n{{- url -}}\n",
                _ => bail!("no {name}"),
            })?))
        }
        fn include_relative(&self, _: &str, name: &str) -> Result<Arc<Template>> {
            self.include(name)
        }
        fn markdown(&self, text: &str) -> String {
            text.into()
        }
        fn sass(&self, text: &str, _: bool) -> Result<String> {
            Ok(text.into())
        }
        fn highlight(&self, code: &str, _: &str, _: &str) -> String {
            code.into()
        }
        fn tag(&self, name: &str, _: &str, _: &mut Ctx) -> Result<String> {
            bail!("no {name}")
        }
        fn now(&self) -> Value {
            Value::Nil
        }
    }

    fn render(template: &str) -> String {
        let globals = crate::yaml::parse_map(
            "pages: [{title: A, n: 2}, {title: B, parent: A, n: 1}, {n: 3}]\nhash: {a: 1, b: 2}\nword: some Text\nnums: [3, 1, 2]\n",
        )
        .unwrap();
        Ctx::new(&Bare, globals).render(&parse(template).unwrap()).unwrap()
    }

    #[test]
    fn blocks_without_output_leave_no_whitespace() {
        assert_eq!(render("a{% if true %}\n {% assign x = 1 %}\n{% endif %}b{{ x }}"), "ab1");
        assert_eq!(render("{%- capture s -%}\n {% include set.html src='/i' %}\n{%- endcapture -%}[{{ s }}]"), "[u/i]");
        assert_eq!(render("{% for n in nums %} {% endfor %}{% if true %} x {% endif %}"), " x ");
    }

    #[test]
    fn filters_on_objects() {
        assert_eq!(render("{% assign g = pages | where_exp: 'i', 'i.title != nil' | group_by: 'parent' %}{% for x in g %}{{ x.name }}:{{ x.items | map: 'title' }}:{{ x.size }};{% endfor %}"), ":A:1;A:B:1;");
        assert_eq!(render("{% assign g = pages | group_by: 'parent' | where_exp: 'i', \"i.name == ''\" | map: 'items' | first %}{{ g.size }}"), "2");
        assert_eq!(render("{% assign g = pages | group_by_exp: 'i', 'i.title | jsonify | slice: 0 | size' %}{% for x in g %}{% if x.name == 1 %}{{ x.size }}{% endif %}{% endfor %}"), "3");
        assert_eq!(render("{{ pages | sort: 'n' | map: 'title' | join: ',' }}"), "B,A,");
        assert_eq!(render("{{ pages | where: 'title', 'B' | map: 'n' }}"), "1");
    }

    #[test]
    fn loops_and_conditions() {
        assert_eq!(render("{% for p in hash %}{{ p[0] }}={{ p[1] }}{% unless forloop.last %},{% endunless %}{% endfor %}"), "a=1,b=2");
        assert_eq!(render("{% if word contains 'Text' and nums.size == 3 %}y{% endif %}"), "y");
        assert_eq!(render("{% for i in (1..9) limit: 2 offset: 3 %}{{ i }}{% else %}none{% endfor %}"), "45");
        assert_eq!(render("{% if missing == nil or false and true %}y{% endif %}{% if missing.deep.er %}n{% endif %}"), "y");
        assert_eq!(render("{% case word %}{% when 'x', 'some Text' %}1{% else %}2{% endcase %}"), "1");
    }
}
