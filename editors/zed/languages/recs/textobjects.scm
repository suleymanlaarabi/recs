(function_declaration body: (_ "{" (_)* @function.inside "}")) @function.around
(system_declaration body: (_ "{" (_)* @function.inside "}")) @function.around
(handler_declaration body: (_ "{" (_)* @function.inside "}")) @function.around
(entity_handler body: (_ "{" (_)* @function.inside "}")) @function.around
(hook_declaration body: (_ "{" (_)* @function.inside "}")) @function.around

(struct_declaration) @class.around
(relation_declaration) @class.around
(event_declaration) @class.around
(prefab_declaration body: (_ "{" (_)* @class.inside "}")) @class.around
(mesh_declaration body: (_ "{" (_)* @class.inside "}")) @class.around
(entity_declaration body: (_ "{" (_)* @class.inside "}")) @class.around

(line_comment)+ @comment.around
(block_comment) @comment.around
