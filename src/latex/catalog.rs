//! The common commands and environments that autocomplete knows about.

/// Commands with their arguments. Every `{}` becomes a field to fill in.
const COMMANDS: &str = r#"
documentclass{} usepackage{} usepackage[]{} input{} include{} includeonly{} begin{} end{}
part{} chapter{} chapter*{} section{} section*{} subsection{} subsection*{} subsubsection{}
subsubsection*{} paragraph{} subparagraph{} appendix tableofcontents listoffigures listoftables
title{} author{} date{} today maketitle thanks{} and
label{} ref{} eqref{} pageref{} autoref{} nameref{} cref{} Cref{} cite{} citep{} citet{}
parencite{} textcite{} autocite{} footcite{} nocite{} bibliography{} bibliographystyle{}
addbibresource{} printbibliography
item item[] caption{} caption[]{} centering includegraphics{} includegraphics[width=\linewidth]{}
graphicspath{} hline cline{} toprule midrule bottomrule cmidrule{} multicolumn{}{}{} multirow{}{}{}
rowcolor{} cellcolor{}
textbf{} textit{} texttt{} textsc{} textsf{} textrm{} textsl{} textup{} textmd{} textnormal{}
emph{} underline{} textcolor{}{} color{} colorbox{}{} textsuperscript{} textsubscript{} verb
footnote{} footnotemark footnotetext{} marginpar{} url{} href{}{} hyperref[]{} enquote{} quad qquad
tiny scriptsize footnotesize small normalsize large Large LARGE huge Huge
bfseries itshape ttfamily scshape sffamily rmfamily normalfont mdseries upshape
newcommand{}{} newcommand{}[]{} renewcommand{}{} providecommand{}{} newenvironment{}{}{}
newtheorem{}{} DeclareMathOperator{}{} setlength{}{} addtolength{}{} newlength{} setcounter{}{}
addtocounter{}{} newcounter{} stepcounter{} the value{}
newpage clearpage cleardoublepage pagebreak linebreak newline noindent indent par hspace{} vspace{}
hspace*{} vspace*{} hfill vfill smallskip medskip bigskip hrule rule{}{} raggedright raggedleft
linewidth textwidth columnwidth textheight paperwidth paperheight baselineskip parindent parskip
pagestyle{} thispagestyle{} pagenumbering{} phantomsection addcontentsline{}{}{} geometry{}
hypersetup{} parbox{}{} mbox{} fbox{} makebox[]{} framebox[]{} raisebox{}{} scalebox{}{}
resizebox{}{}{} rotatebox{}{} minipage hphantom{} vphantom{} phantom{}
frametitle{} framesubtitle{} titlepage usetheme{} usecolortheme{} pause only<>{} onslide<>{}
uncover<>{} alert{} institute{} subtitle{} insertframenumber
frac{}{} dfrac{}{} tfrac{}{} cfrac{}{} binom{}{} sqrt{} sqrt[]{} sum prod int iint iiint oint lim
limsup liminf max min sup inf arg det dim ker gcd deg exp ln log lg sin cos tan cot sec csc
arcsin arccos arctan sinh cosh tanh coth Pr hom bmod pmod{}
left right middle big Big bigg Bigg bigl bigr Bigl Bigr limits nolimits displaystyle textstyle
scriptstyle mathrm{} mathbf{} mathbb{} mathcal{} mathfrak{} mathsf{} mathit{} mathtt{} mathscr{}
boldsymbol{} bm{} text{} intertext{} operatorname{} operatorname*{} tag{} tag*{} notag nonumber
substack{} overset{}{} underset{}{} stackrel{}{} overline{} overbrace{} underbrace{} boxed{}
hat{} widehat{} tilde{} widetilde{} bar{} vec{} dot{} ddot{} acute{} grave{} breve{} check{}
mathring{} overrightarrow{} overleftarrow{} xrightarrow{} xleftarrow{} cancel{} prime
ldots cdots vdots ddots dots dotsc dotsb LaTeX TeX LaTeXe qedhere
makeatletter makeatother ensuremath{} protect relax def let
SI{}{} si{} num{} qty{}{} unit{} ang{}
draw fill node path coordinate foreach tikzset{} usetikzlibrary{} pgfplotsset{} addplot
lstinline lstset{} lstinputlisting{} mintinline{}{} todo{} missingfigure{} lipsum[] blindtext
acrshort{} acrlong{} acrfull{} gls{} Gls{} glspl{} newacronym{}{}{} index{} printindex
"#;

/// Symbols, each followed by what it looks like.
const SYMBOLS: &str = r#"
alpha α beta β gamma γ delta δ epsilon ϵ varepsilon ε zeta ζ eta η theta θ vartheta ϑ iota ι kappa κ
lambda λ mu μ nu ν xi ξ pi π varpi ϖ rho ρ varrho ϱ sigma σ varsigma ς tau τ upsilon υ phi ϕ varphi φ
chi χ psi ψ omega ω Gamma Γ Delta Δ Theta Θ Lambda Λ Xi Ξ Pi Π Sigma Σ Upsilon Υ Phi Φ Psi Ψ Omega Ω
infty ∞ partial ∂ nabla ∇ forall ∀ exists ∃ nexists ∄ emptyset ∅ varnothing ∅ aleph ℵ hbar ℏ ell ℓ
Re ℜ Im ℑ wp ℘ angle ∠ triangle △ square □ blacksquare ■ bot ⊥ top ⊤ neg ¬ degree ° dagger † ddagger ‡
pm ± mp ∓ times × div ÷ cdot ⋅ ast ∗ star ⋆ circ ∘ bullet • oplus ⊕ ominus ⊖ otimes ⊗ odot ⊙ wedge ∧
vee ∨ cap ∩ cup ∪ setminus ∖ bigcap ⋂ bigcup ⋃ bigoplus ⨁ bigotimes ⨂ bigwedge ⋀ bigvee ⋁ coprod ∐
leq ≤ le ≤ geq ≥ ge ≥ neq ≠ ne ≠ ll ≪ gg ≫ approx ≈ sim ∼ simeq ≃ cong ≅ equiv ≡ propto ∝ prec ≺
succ ≻ preceq ⪯ succeq ⪰ parallel ∥ perp ⊥ mid ∣ nmid ∤ leqslant ⩽ geqslant ⩾ lesssim ≲ gtrsim ≳
in ∈ notin ∉ ni ∋ subset ⊂ supset ⊃ subseteq ⊆ supseteq ⊇ subsetneq ⊊ supsetneq ⊋ models ⊨ vdash ⊢
to → gets ← rightarrow → leftarrow ← leftrightarrow ↔ Rightarrow ⇒ Leftarrow ⇐ Leftrightarrow ⇔
longrightarrow ⟶ longleftarrow ⟵ Longrightarrow ⟹ Longleftarrow ⟸ iff ⟺ implies ⟹ mapsto ↦
longmapsto ⟼ uparrow ↑ downarrow ↓ updownarrow ↕ Uparrow ⇑ Downarrow ⇓ hookrightarrow ↪
hookleftarrow ↩ rightharpoonup ⇀ rightleftharpoons ⇌ nearrow ↗ searrow ↘ swarrow ↙ nwarrow ↖
langle ⟨ rangle ⟩ lfloor ⌊ rfloor ⌋ lceil ⌈ rceil ⌉ lvert | rvert | lVert ‖ rVert ‖ vert | Vert ‖
therefore ∴ because ∵ checkmark ✓ S § P ¶ pounds £ copyright © ldotp . colon :
"#;

/// What people use most comes first among equally good matches.
const FAVOURITES: &str = r#"
\begin{} \end{} \section{} \subsection{} \subsubsection{} \chapter{} \label{} \ref{} \eqref{} \cite{}
\textbf{} \textit{} \emph{} \texttt{} \item \frac{}{} \sqrt{} \sum \int \includegraphics{} \caption{}
\centering \usepackage{} \footnote{} \url{} \href{}{} \alpha \beta \left \right \text{} \mathbf{}
\mathbb{} \mathrm{} \input{} \include{} \infty \partial \times \cdot \leq \geq \rightarrow
"#;

/// Environments that need nothing special.
const PLAIN: &str = "
document abstract center flushleft flushright quote quotation verse titlepage appendices
equation equation* align align* gather gather* multline multline* split cases aligned gathered
alignat* matrix pmatrix bmatrix Bmatrix vmatrix Vmatrix smallmatrix math displaymath subequations
theorem lemma proposition corollary definition example remark proof
verbatim lstlisting minted comment tikzpicture axis scope subfigure wrapfigure landscape
algorithm algorithmic tabbing letter filecontents
";

pub struct Command {
    /// With the backslash and the brackets, such as `\frac{}{}`.
    pub label: String,
    pub symbol: Option<&'static str>,
    pub favourite: bool,
}

pub struct Environment {
    pub name: &'static str,
    /// Arguments after the name, with `${}` for every field.
    pub arguments: &'static str,
    /// The lines inside. A tab stands for one step of indentation. Empty for a single field.
    pub body: &'static str,
}

pub fn commands() -> impl Iterator<Item = Command> {
    let favourites: Vec<_> = FAVOURITES.split_whitespace().collect();
    let symbols: Vec<_> = SYMBOLS.split_whitespace().collect();
    let symbols = symbols
        .as_chunks()
        .0
        .iter()
        .map(|[name, symbol]| (*name, Some(*symbol)))
        .collect::<Vec<_>>();
    COMMANDS
        .split_whitespace()
        .map(|command| (command, None))
        .chain(symbols)
        .map(move |(name, symbol)| {
            let label = format!("\\{name}");
            Command {
                favourite: favourites.contains(&label.as_str()),
                label,
                symbol,
            }
        })
}

const LIST: &str = "\t\\item ${}";

const SPECIAL: &[(&str, &str, &str)] = &[
    ("itemize", "", LIST),
    ("enumerate", "", LIST),
    ("description", "", "\t\\item[${}] ${}"),
    (
        "figure",
        "[${htbp}]",
        "\t\\centering\n\t\\includegraphics[width=0.8\\linewidth]{${}}\n\t\\caption{${}}\n\t\\label{fig:${}}",
    ),
    (
        "table",
        "[${htbp}]",
        "\t\\centering\n\t\\caption{${}}\n\t\\label{tab:${}}\n\t\\begin{tabular}{${lll}}\n\t\t${}\n\t\\end{tabular}",
    ),
    ("figure*", "", ""),
    ("table*", "", ""),
    ("tabular", "{${lll}}", ""),
    ("tabularx", "{${\\linewidth}}{${lX}}", ""),
    ("longtable", "{${lll}}", ""),
    ("array", "{${ccc}}", ""),
    ("minipage", "{${0.5\\linewidth}}", ""),
    ("frame", "{${Title}}", ""),
    ("block", "{${Title}}", ""),
    ("alertblock", "{${Title}}", ""),
    ("exampleblock", "{${Title}}", ""),
    (
        "columns",
        "",
        "\t\\begin{column}{0.5\\textwidth}\n\t\t${}\n\t\\end{column}",
    ),
    ("column", "{${0.5\\textwidth}}", ""),
    ("multicols", "{${2}}", ""),
    ("thebibliography", "{${99}}", ""),
    ("alignat", "{${2}}", ""),
];

pub fn environments() -> impl Iterator<Item = Environment> {
    SPECIAL
        .iter()
        .copied()
        .chain(PLAIN.split_whitespace().map(|name| (name, "", "")))
        .map(|(name, arguments, body)| Environment {
            name,
            arguments,
            body,
        })
}
