# Overlay 70-conn-search: provider detail page swaps the whole list (incl. its search box) for
# "No connections yet" whenever the filtered list is empty. Delete the last match of a search, or
# search for nothing, and the box vanishes: the query can't be cleared and the page looks empty.
# Keep the list (with its search box) while a search is active; empty state only for a real zero.
P = "src/app/(dashboard)/dashboard/providers/[id]/PageClient.js"
sub(P, "          {connections.length === 0 ? (", "          {connections.length === 0 && !connSearchInput ? (")
