import { label, type Props } from "./util.js";

export function Item<T extends string>({ name, count }: Props<T>) {
    return (
        <li className="item" data-count={count!} aria-label={label as string}>
            {name} &amp; more   text
            <>
                <span key={1} {...{ id: "s" }}>{count > 1 ? "many" : <b>one</b>}</span>
            </>
            {/* a comment */}
            <ns:tag attr='single' />
        </li>
    );
}

export const List = (props: { items: string[] }) => <ul>{props.items.map((n) => <Item<string> name={n} count={1} />)}</ul>;
export const Generic = <T,>(x: T) => x;
