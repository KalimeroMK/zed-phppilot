<?php

declare(strict_types=1);

namespace App\Entity;

use App\Repository\ArticleRepository;
use Doctrine\ORM\Mapping as ORM;

#[ORM\Entity(repositoryClass: ArticleRepository::class)]
#[ORM\Table(name: 'articles')]
class Article
{
    #[ORM\Id]
    #[ORM\Column]
    public int $id;

    #[ORM\Column(length: 255)]
    public string $title = '';

    #[ORM\ManyToOne(targetEntity: Category::class)]
    public ?Category $category = null;
}
