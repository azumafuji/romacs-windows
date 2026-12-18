# Find a Lisp library

Start with what you want to do. Each directory groups the libraries that
do that job, wherever the code first came from.

| I want to… | Look in |
| --- | --- |
| Open, save or browse files | [files](files/) and [remote files](files/remote/) |
| Change text or switch buffers | [editing](editing/) and [buffers](editing/buffers/) |
| Find text or complete a name | [search](search/) and [completion](completion/) |
| Bind a key or use modal editing | [keys](keys/) and [evil](evil/) |
| Draw a window, menu or theme | [ui](ui/) |
| Write notes or read documents | [org](org/), [text](text/) and [documents](documents/) |
| Work with dates or numbers | [calendar](calendar/) and [calculator](calculator/) |
| Edit code or parse a language | [languages](languages/) and [tree-sitter](languages/treesit/) |
| Build a project or review changes | [projects](projects/) and [vc](vc/) |
| Read help or run Lisp | [help](help/) and [elisp](elisp/) |
| Talk to an agent or run a shell | [agents](agents/) and [terminal](terminal/) |
| Read mail, browse the web or sign in | [mail](mail/), [browser](browser/) and [passwords](passwords/) |
| Handle scripts, input methods or character sets | [international](international/) |
| Read data or draw images | [data](data/) and [graphics](graphics/) |
| Start, configure or restore the editor | [session](session/) and [config](config/) |
| Use the OS, external services or the network | [system](system/), [services](services/) and [network](network/) |

For example, [dired.el](files/dired.el) and [romacs-dired.el](files/romacs-dired.el)
both live in [files](files/). Use `M-x find-library` to open a library by name.

Two directories have special loading rules. [packages](packages/) holds
bundled packages. [vm](vm/) holds the Lisp parts of VM primitives, which
the machine reads directly.

[The manifest](bundled.json) defines the search order. [The contributor
guide](AGENTS.md) explains how to add a library.
