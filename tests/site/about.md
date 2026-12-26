---
layout: page
title: About "us"
permalink: /about/
redirect_from: [/who/, /team.html]
image: /images/dot.png
last_modified_at: 2024-02-03
---
* toc
{:toc}

## Data

{% for p in site.data.team %}
- **{{ p.name }}** ({{ p.role | downcase }}){% if p.langs %}: {{ p.langs | join: ", " }}{% endif %}{% if p.started %} since {{ p.started | date: "%b %Y" }}{% endif %}
{% endfor %}

{% for r in site.data.rows %}{{ r.id }}={{ r.label }};{% endfor %}
{{ site.data.nested | jsonify }}

## Filters & friends

{% assign words = "pear apple fig" | split: " " | sort %}
`{{ words | array_to_sentence_string }}` {{ words | size | plus: 1.5 }} {{ 7 | divided_by: 2 }} {{ 7 | divided_by: 2.0 }}
{{ "Hello Wörld, you" | slugify }} {{ "Tëst Page" | slugify: "latin" }} {{ "a b&c" | cgi_escape }} {{ "a b&c" | uri_escape }}
{{ "2024-05-06 07:08:09 +0000" | date_to_xmlschema }} {{ "2024-05-06" | date_to_string: "ordinal", "US" }}
{{ site.posts | map: "title" | join: " / " }}
{{ site.posts | where: "featured", true | size }} {{ site.posts | where_exp: "p", "p.tags contains 'food'" | size }}
{% assign g = site.posts | group_by: "featured" %}{% for i in g %}{{ i.name }}:{{ i.items | size }},{{ i.size }} {% endfor %}
{{ "one two three four" | truncatewords: 2 }} {{ "some long text here" | truncate: 10 }}
{{ "x" | append: "y" | prepend: "w" | upcase | replace: "Y", "<b>" | escape }}

### Tags

{% include card.html kind="note" text="A *note* with `code`" %}
{% capture c %}captured {{ "it" }}{% endcapture %}{{ c }}
{% case page.title %}{% when "nope" %}no{% else %}else{% endcase %}
{% for i in (1..5) reversed %}{% if i == 2 %}{% break %}{% endif %}{% cycle "a", "b" %}{{ forloop.index }}{% unless forloop.last %},{% endunless %}{% endfor %}
{% raw %}{{ not rendered }}{% endraw %}
[a post]({% post_url 2024-01-15-kramdown %}) and [a page]({% link docs/guide.md %})

{% highlight ruby linenos %}
def hi(name)
  puts "Hi, #{name}" # comment
end
{% endhighlight %}

### Data
Same heading twice.
