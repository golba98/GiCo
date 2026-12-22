$ErrorActionPreference = 'Stop'
$out = [Console]::Out
$language = 'System.Management.Automation.Language.'
function Quote([string] $text) {
    $b = [Text.StringBuilder]::new('"')
    foreach ($c in $text.ToCharArray()) {
        $n = [int] $c
        if ($n -lt 32 -or $n -gt 126 -or $n -eq 34 -or $n -eq 92) {
            [void] $b.Append('\u').Append($n.ToString('x4'))
        } else {
            [void] $b.Append($c)
        }
    }
    $b.Append('"').ToString()
}
$out.WriteLine('{"version":' + (Quote $PSVersionTable.PSVersion.ToString()) + '}')
$out.Flush()
while ($null -ne ($line = [Console]::In.ReadLine())) {
    try {
        $text = if ($line) { -join [char[]] [int[]] $line.Split(' ') } else { '' }
        $tokens = $null
        $errors = $null
        $root = [Management.Automation.Language.Parser]::ParseInput($text, [ref] $tokens, [ref] $errors)
        $b = [Text.StringBuilder]::new('{"errors":[')
        $comma = ''
        foreach ($e in $errors) {
            [void] $b.Append($comma).Append((Quote $e.Message))
            $comma = ','
        }
        [void] $b.Append('],"nodes":[')
        $numbers = [Collections.Generic.Dictionary[object, int]]::new()
        $comma = ''
        foreach ($n in $root.FindAll({ $true }, $true)) {
            $number = $numbers.Count
            if ($number -ge 4000) { throw 'too long' }
            $numbers[$n] = $number
            $parent = -1
            if ($n.Parent -and $numbers.ContainsKey($n.Parent)) { $parent = $numbers[$n.Parent] }
            $kind = $n.GetType().Name
            $name = ''
            $detail = ''
            switch ($kind) {
                'StringConstantExpressionAst' { $name = $n.Value; $detail = $n.StringConstantType }
                'ExpandableStringExpressionAst' { $name = $n.Value; $detail = $n.StringConstantType }
                'ConstantExpressionAst' { $name = [string] $n.Value }
                'VariableExpressionAst' { $name = $n.VariablePath.UserPath; if ($n.Splatted) { $detail = 'Splatted' } }
                'CommandAst' { $detail = $n.InvocationOperator }
                'CommandParameterAst' { $name = $n.ParameterName }
                'MemberExpressionAst' { if ($n.Static) { $detail = 'Static' } }
                'InvokeMemberExpressionAst' { if ($n.Static) { $detail = 'Static' } }
                'TypeExpressionAst' { $name = $n.TypeName.FullName }
                'TypeConstraintAst' { $name = $n.TypeName.FullName }
                'AttributeAst' { $name = $n.TypeName.FullName }
                'BinaryExpressionAst' { $detail = $n.Operator }
                'UnaryExpressionAst' { $detail = $n.TokenKind }
                'AssignmentStatementAst' { $detail = $n.Operator }
                'FileRedirectionAst' { $name = $n.FromStream; if ($n.Append) { $detail = 'Append' } }
                'MergingRedirectionAst' { $name = $n.FromStream; $detail = $n.ToStream }
                'PipelineAst' { if ($n.Background) { $detail = 'Background' } }
                'PipelineChainAst' { $detail = $n.Operator }
                'FunctionDefinitionAst' { $name = $n.Name }
                'ParameterAst' { $name = $n.Name.VariablePath.UserPath }
                'ForEachStatementAst' { $detail = $n.Flags }
            }
            [void] $b.Append($comma).Append('[').Append($parent).Append(',"').Append($kind).Append('",')
            [void] $b.Append($n.Extent.StartOffset).Append(',').Append($n.Extent.EndOffset).Append(',')
            [void] $b.Append((Quote $name)).Append(',').Append((Quote $detail)).Append(']')
            $comma = ','
        }
        $out.WriteLine($b.Append(']}').ToString())
    } catch {
        $out.WriteLine('{"failed":' + (Quote ([string] $_)) + '}')
    }
    $out.Flush()
}
