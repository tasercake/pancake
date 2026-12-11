"""Extract the main noun phrase from a photographic subject description."""

import json
import sys

import spacy


PRESENTATION = {"photo", "photograph", "image", "view", "render", "rendering", "picture", "close-up"}
NOMINAL = {"NOUN", "PROPN"}
MODIFIER_MARKERS = {"type", "kind", "sort", "style"}
GENERIC_CONTAINERS = {"specimen", "sample", "object", "item"}


def compound(token):
    words = [token]
    words.extend(child for child in token.children if child.dep_ == "compound" and child.pos_ in NOMINAL
                 and child.lemma_.lower() not in MODIFIER_MARKERS)
    doc = token.doc
    result = []
    for word in sorted(words, key=lambda item: item.i):
        start = word.i
        end = word.i
        while start >= 2 and doc[start - 1].text == "-" and not doc[start - 2].whitespace_ and not doc[start - 1].whitespace_:
            start -= 2
        while end + 2 < len(doc) and doc[end + 1].text == "-" and not doc[end].whitespace_ and not doc[end + 1].whitespace_:
            end += 2
        name = doc[start:end + 1].text
        if name not in result:
            result.append(name)
    return " ".join(result)


def object_of(token):
    return next((child for prep in token.children if prep.dep_ == "prep" and prep.lower_ == "of"
                 for child in prep.children if child.dep_ == "pobj" and child.pos_ in NOMINAL), None)


def main_noun(doc):
    sentence = next(iter(doc.sents), None)
    if sentence is None:
        return None
    noun = sentence.root
    if noun.pos_ not in NOMINAL:
        noun = next((child for child in noun.children if child.pos_ in NOMINAL
                     and child.dep_ in {"dobj", "obj", "nsubj", "attr"}), None)
    if noun is None:
        return None
    component = object_of(noun)
    if noun.lemma_.lower() in PRESENTATION:
        if component is None:
            return None
        noun = component
        component = object_of(noun)
    if component is None and (noun.lower_ in GENERIC_CONTAINERS or noun.lemma_.lower() in GENERIC_CONTAINERS):
        compounds = [child for child in noun.children if child.dep_ == "compound" and child.pos_ in NOMINAL
                     and child.lemma_.lower() not in MODIFIER_MARKERS]
        if compounds:
            noun = max(compounds, key=lambda token: token.i)
    phrase = compound(noun)
    if component is not None:
        phrase += " of " + compound(component)
    return phrase


def main():
    nlp = spacy.load("en_core_web_sm", exclude=("ner",))
    prompts = json.load(sys.stdin)
    print(json.dumps([main_noun(document) for document in nlp.pipe(prompts)], ensure_ascii=False))


if __name__ == "__main__":
    main()
