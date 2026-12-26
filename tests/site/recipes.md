---
title: Recipes
---
# Recipes

{% for r in site.recipes %}
* [{{ r.title }}]({{ r.url | relative_url }}) {{ r.content | strip_html | strip_newlines }}
{% endfor %}

{% assign c = site.collections | where: "label", "recipes" | first %}{{ c.docs | size }} {{ c.output }}

{% for t in site.tags %}{{ t[0] }}({{ t[1] | size }}) {% endfor %}
{% for t in site.categories %}{{ t | first }}({{ t | last | size }}) {% endfor %}
